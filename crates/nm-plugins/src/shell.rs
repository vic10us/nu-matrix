//! Floating editor window shared by all plugin formats: a top-level tool window owned by the
//! Router window, a Bypass toggle in a bar, and a child window the plugin's view is attached to.
//! Created and serviced on the UI thread (the app's message loop dispatches its messages).

use std::cell::{Cell, RefCell};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows_sys::Win32::Graphics::Gdi::{COLOR_BTNFACE, GetSysColorBrush};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

pub const BAR: i32 = 30;
const ID_BYPASS: usize = 1;

/// Flags the app polls.
#[derive(Default)]
pub struct Signals {
    pub closed: AtomicBool,
    pub bypass_clicked: AtomicBool,
}

struct State {
    child: Cell<HWND>,
    signals: Arc<Signals>,
    /// Called with the new content size when the user resizes the window.
    on_size: RefCell<Option<Box<dyn Fn(i32, i32)>>>,
}

pub struct Shell {
    pub hwnd: HWND,
    pub child: HWND,
    button: HWND,
    state: *mut State,
    pub signals: Arc<Signals>,
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(Some(0)).collect()
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    unsafe {
        let st = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const State;
        match msg {
            WM_CLOSE => {
                if let Some(st) = st.as_ref() {
                    st.signals.closed.store(true, Ordering::Release);
                }
                ShowWindow(hwnd, SW_HIDE);
                return 0;
            }
            WM_COMMAND if (wp & 0xffff) == ID_BYPASS => {
                if let Some(st) = st.as_ref() {
                    st.signals.bypass_clicked.store(true, Ordering::Release);
                }
                return 0;
            }
            WM_SIZE => {
                if let Some(st) = st.as_ref() {
                    let (w, h) = ((lp & 0xffff) as i32, (((lp >> 16) & 0xffff) as i32 - BAR).max(1));
                    let child = st.child.get();
                    if !child.is_null() {
                        SetWindowPos(child, std::ptr::null_mut(), 0, BAR, w, h, SWP_NOZORDER | SWP_NOACTIVATE);
                    }
                    if wp as u32 != SIZE_MINIMIZED {
                        if let Ok(f) = st.on_size.try_borrow() {
                            if let Some(f) = f.as_ref() {
                                f(w, h);
                            }
                        }
                    }
                }
            }
            _ => {}
        }
        DefWindowProcW(hwnd, msg, wp, lp)
    }
}

fn register() -> (Vec<u16>, Vec<u16>) {
    let (main, view) = (wide("nmPluginEditor"), wide("nmPluginView"));
    unsafe {
        let hinst = GetModuleHandleW(std::ptr::null());
        let procs: [(&Vec<u16>, WNDPROC); 2] = [(&main, Some(wndproc)), (&view, Some(DefWindowProcW))];
        for (name, proc_) in procs {
            let wc = WNDCLASSW {
                style: CS_HREDRAW | CS_VREDRAW,
                lpfnWndProc: proc_,
                cbClsExtra: 0,
                cbWndExtra: 0,
                hInstance: hinst,
                hIcon: std::ptr::null_mut(),
                hCursor: LoadCursorW(std::ptr::null_mut(), IDC_ARROW),
                hbrBackground: GetSysColorBrush(COLOR_BTNFACE),
                lpszMenuName: std::ptr::null(),
                lpszClassName: name.as_ptr(),
            };
            RegisterClassW(&wc); // fails harmlessly when already registered
        }
    }
    (main, view)
}

fn outer_size(w: i32, h: i32, style: u32) -> (i32, i32) {
    let mut r = RECT { left: 0, top: 0, right: w, bottom: h + BAR };
    unsafe { AdjustWindowRectEx(&mut r, style, 0, WS_EX_TOOLWINDOW) };
    (r.right - r.left, r.bottom - r.top)
}

/// Resizes an editor (top-level window and content child) to a content size; usable from plugin
/// callbacks that only know the window handles.
pub fn resize(top: isize, child: isize, w: i32, h: i32) {
    unsafe {
        let style = GetWindowLongW(top as HWND, GWL_STYLE) as u32;
        let (ow, oh) = outer_size(w, h, style);
        SetWindowPos(top as HWND, std::ptr::null_mut(), 0, 0, ow, oh, SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE);
        SetWindowPos(child as HWND, std::ptr::null_mut(), 0, BAR, w, h, SWP_NOZORDER | SWP_NOACTIVATE);
    }
}

impl Shell {
    /// Creates the (hidden) window for content of `w` × `h`; call [`Shell::reveal`] after the
    /// plugin's view is attached to [`Shell::child`].
    pub fn open(owner: isize, title: &str, bypass: bool, w: i32, h: i32, resizable: bool) -> Result<Shell, String> {
        unsafe {
            let (main_cls, view_cls) = register();
            let hinst = GetModuleHandleW(std::ptr::null());
            let (w, h) = (w.max(120), h.max(60));
            let style = WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU | WS_MINIMIZEBOX | WS_CLIPCHILDREN | if resizable { WS_THICKFRAME } else { 0 };
            let (ow, oh) = outer_size(w, h, style);
            let t = wide(title);
            let hwnd = CreateWindowExW(WS_EX_TOOLWINDOW, main_cls.as_ptr(), t.as_ptr(), style, CW_USEDEFAULT, CW_USEDEFAULT, ow, oh, owner as HWND, std::ptr::null_mut(), hinst, std::ptr::null());
            if hwnd.is_null() {
                return Err("cannot create the editor window".into());
            }
            let child = CreateWindowExW(0, view_cls.as_ptr(), std::ptr::null(), WS_CHILD | WS_VISIBLE | WS_CLIPCHILDREN, 0, BAR, w, h, hwnd, std::ptr::null_mut(), hinst, std::ptr::null());
            let btn_txt = wide("Bypass");
            let button = CreateWindowExW(0, wide("BUTTON").as_ptr(), btn_txt.as_ptr(), WS_CHILD | WS_VISIBLE | (BS_AUTOCHECKBOX | BS_PUSHLIKE) as u32, 6, 4, 72, BAR - 8, hwnd, ID_BYPASS as _, hinst, std::ptr::null());
            SendMessageW(button, BM_SETCHECK, bypass as usize, 0);
            let signals = Arc::new(Signals::default());
            let state = Box::into_raw(Box::new(State { child: Cell::new(child), signals: signals.clone(), on_size: RefCell::new(None) }));
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, state as isize);
            Ok(Shell { hwnd, child, button, state, signals })
        }
    }

    pub fn child(&self) -> isize {
        self.child as isize
    }

    pub fn top(&self) -> isize {
        self.hwnd as isize
    }

    /// Callback for user resizes (content size).
    pub fn on_user_resize(&self, f: Box<dyn Fn(i32, i32)>) {
        unsafe { *(*self.state).on_size.borrow_mut() = Some(f) };
    }

    pub fn reveal(&self) {
        unsafe { ShowWindow(self.hwnd, SW_SHOW) };
    }

    pub fn show(&self) {
        unsafe {
            ShowWindow(self.hwnd, SW_SHOW);
            SetForegroundWindow(self.hwnd);
        }
        self.signals.closed.store(false, Ordering::Release);
    }

    pub fn set_bypass(&self, on: bool) {
        unsafe { SendMessageW(self.button, BM_SETCHECK, on as usize, 0) };
    }

    pub fn take_closed(&self) -> bool {
        self.signals.closed.load(Ordering::Acquire)
    }

    pub fn take_bypass_click(&self) -> bool {
        self.signals.bypass_clicked.swap(false, Ordering::AcqRel)
    }
}

impl Drop for Shell {
    fn drop(&mut self) {
        unsafe {
            SetWindowLongPtrW(self.hwnd, GWLP_USERDATA, 0);
            drop(Box::from_raw(self.state));
            DestroyWindow(self.hwnd);
        }
    }
}

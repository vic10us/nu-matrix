//! File locations. VB-Audio Matrix keeps its files in `Documents\VBAudioMatrix\`
//! (`VBAudioMatrixCoconut_LastSettings.xml`, …, preset folder `<OptionPreset>\`); the clone uses
//! its own folder `Documents\nu-matrix\` with the same file names and formats, so it never
//! overwrites VB-Audio Matrix's files. On first start it imports VB-Audio Matrix's last settings.

use std::path::{Path, PathBuf};

pub const LAST: &str = "VBAudioMatrixCoconut_LastSettings.xml";
pub const TODAY: &str = "VBAudioMatrixCoconut_TodaySettings.xml";
pub const YESTERDAY: &str = "VBAudioMatrixCoconut_YesterdaySettings.xml";
pub const DEFAULT: &str = "VBAudioMatrixCoconut_Default.xml";

#[cfg(windows)]
pub fn documents() -> Option<PathBuf> {
    use windows_sys::Win32::UI::Shell::SHGetFolderPathW;
    let mut buf = [0u16; 260];
    // CSIDL_PERSONAL = 5.
    let hr = unsafe { SHGetFolderPathW(std::ptr::null_mut(), 5, std::ptr::null_mut(), 0, buf.as_mut_ptr()) };
    if hr != 0 {
        return None;
    }
    let n = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    Some(PathBuf::from(String::from_utf16_lossy(&buf[..n])))
}

#[cfg(not(windows))]
pub fn documents() -> Option<PathBuf> {
    std::env::var_os("HOME").map(PathBuf::from)
}

/// The clone's folder (`Documents\nu-matrix`; `NM_APP_DIR` overrides it, for tests).
pub fn app_dir() -> PathBuf {
    match std::env::var_os("NM_APP_DIR") {
        Some(d) if !d.is_empty() => PathBuf::from(d),
        _ => documents().unwrap_or_else(|| PathBuf::from(".")).join("nu-matrix"),
    }
}

/// VB-Audio Matrix's folder (`Documents\VBAudioMatrix`), read only; not used when `NM_APP_DIR` is set.
pub fn original_dir() -> Option<PathBuf> {
    if std::env::var_os("NM_APP_DIR").is_some() {
        return None;
    }
    documents().map(|d| d.join("VBAudioMatrix"))
}

pub fn preset_dir(base: &Path, option_preset: &str) -> PathBuf {
    base.join(if option_preset.is_empty() { "PresetPatch" } else { option_preset })
}

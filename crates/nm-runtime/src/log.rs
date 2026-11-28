//! Application log in VB-Audio Matrix's format (Log / CLI window, string
//! `#%04i - %04i %s %02i - %02i:%02i:%02i | `), e.g.
//! `#0002 - 2026 NOV 26 - 12:54:17 | USER - Start Audio Engine (in:538 / out:522 / ...)`.

/// Line source tags used by VB-Audio Matrix.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Source {
    /// System (startup, configuration files).
    Syst,
    /// User action in the UI.
    User,
    /// Matrix view.
    View,
    /// Remote command (VBAN-TEXT).
    Vban,
    /// Command line (Log / CLI window).
    Cli,
    /// MIDI mapping.
    Midi,
    /// MCP client (AI assistant).
    Mcp,
}

impl Source {
    pub fn tag(self) -> &'static str {
        match self {
            Self::Syst => "SYST",
            Self::User => "USER",
            Self::View => "VIEW",
            Self::Vban => "VBAN",
            Self::Cli => "CLI ",
            Self::Midi => "MIDI",
            Self::Mcp => "MCP ",
        }
    }
}

#[derive(Default)]
pub struct Log {
    pub lines: Vec<String>,
    count: u32,
}

/// Maximum lines kept in memory.
pub const MAX_LINES: usize = 5000;

impl Log {
    pub fn push(&mut self, src: Source, text: &str) {
        self.count += 1;
        let line = format!("#{:04} - {} | {} - {}", self.count, now(), src.tag(), text);
        if self.lines.len() >= MAX_LINES {
            self.lines.drain(..MAX_LINES / 10);
        }
        self.lines.push(line);
    }

    /// Lines logged since startup (including those no longer kept).
    pub fn total(&self) -> u32 {
        self.count
    }
}

const MONTHS: [&str; 12] = ["JAN", "FEB", "MAR", "APR", "MAY", "JUN", "JUL", "AUG", "SEP", "OCT", "NOV", "DEC"];

/// `2026 NOV 26 - 12:54:17` in local time.
pub fn now() -> String {
    let (y, mo, d, h, mi, s) = local_time();
    format!("{y:04} {} {d:02} - {h:02}:{mi:02}:{s:02}", MONTHS[(mo as usize).clamp(1, 12) - 1])
}

/// (year, month, day, hour, minute, second) local time.
#[cfg(windows)]
pub fn local_time() -> (u16, u16, u16, u16, u16, u16) {
    let mut t = unsafe { std::mem::zeroed::<windows_sys::Win32::Foundation::SYSTEMTIME>() };
    unsafe { windows_sys::Win32::System::SystemInformation::GetLocalTime(&mut t) };
    (t.wYear, t.wMonth, t.wDay, t.wHour, t.wMinute, t.wSecond)
}

#[cfg(not(windows))]
pub fn local_time() -> (u16, u16, u16, u16, u16, u16) {
    (1970, 1, 1, 0, 0, 0)
}

//! App options VB-Audio Matrix keeps in the registry (`HKCU\…\VBAudioMatrixCoconut`: preferred SR,
//! buffering, view options, …). The clone keeps them in `Documents\nu-matrix\nu-matrix.cfg`
//! (`key=value` lines).

use std::path::PathBuf;

#[derive(Debug, Clone, PartialEq)]
pub struct AppConfig {
    /// "Preferred Main SampleRate".
    pub sample_rate: u32,
    /// "Buffering Internal CLOCK".
    pub clock_frames: usize,
    /// "WDM Input Exclusive Mode" (and the output counterpart).
    pub wdm_exclusive_in: bool,
    pub wdm_exclusive_out: bool,
    /// Routing grid: 0 = mini, 1 = standard, 2 = big.
    pub grid_size: u8,
    /// Routing grid: inputs on columns, outputs on lines ("Ix/Oy").
    pub grid_swapped: bool,
    pub wheel_3db: bool,
    pub wheel_reverse: bool,
    pub show_presets: bool,
    pub preset_control_selected_only: bool,
    pub open_grid_on_startup: bool,
    /// Routing view opened by Ctrl+4 / the menu / on startup: the grid (false) or the Router canvas.
    pub router_default: bool,
    pub always_on_top: bool,
    /// "System Tray": icon in the notification area; closing the window hides it there.
    pub tray: bool,
    /// "Show the Window on Startup".
    pub show_on_startup: bool,
    /// "Limit Remote Gain to 0 dBfs".
    pub limit_remote_gain: bool,
    /// "MaxOutDelayMS".
    pub max_out_delay_ms: u32,
    /// "Virtual ASIO Type: Int32LSB".
    pub vasio_int32: bool,
    /// "Restart the Audio Engine Automatically (Master Device)".
    pub auto_restart: bool,
    /// MCP server for AI assistants on `http://127.0.0.1:<mcp_port>/mcp`.
    pub mcp_server: bool,
    pub mcp_port: u16,
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            sample_rate: 48_000,
            clock_frames: 512,
            wdm_exclusive_in: false,
            wdm_exclusive_out: false,
            grid_size: 1,
            grid_swapped: false,
            wheel_3db: false,
            wheel_reverse: false,
            show_presets: true,
            preset_control_selected_only: false,
            open_grid_on_startup: false,
            router_default: false,
            always_on_top: false,
            tray: true,
            show_on_startup: true,
            limit_remote_gain: false,
            max_out_delay_ms: 500,
            vasio_int32: false,
            auto_restart: true,
            mcp_server: false,
            mcp_port: nm_mcp::DEFAULT_PORT,
        }
    }
}

fn path() -> PathBuf {
    nm_runtime::paths::app_dir().join("nu-matrix.cfg")
}

impl AppConfig {
    pub fn load() -> Self {
        let mut c = Self::default();
        let Ok(text) = std::fs::read_to_string(path()) else { return c };
        for line in text.lines() {
            let Some((k, v)) = line.split_once('=') else { continue };
            let (k, v) = (k.trim(), v.trim());
            let b = v == "1";
            match k {
                "SampleRate" => c.sample_rate = v.parse().unwrap_or(c.sample_rate),
                "ClockBuffer" => c.clock_frames = v.parse().unwrap_or(c.clock_frames),
                "WdmExclusiveIn" => c.wdm_exclusive_in = b,
                "WdmExclusiveOut" => c.wdm_exclusive_out = b,
                "GridSize" => c.grid_size = v.parse().unwrap_or(1).min(2),
                "GridSwapped" => c.grid_swapped = b,
                "MouseWheel3dB" => c.wheel_3db = b,
                "MouseWheelReverse" => c.wheel_reverse = b,
                "DisplayPresets" => c.show_presets = b,
                "ControlSelectedPreset" => c.preset_control_selected_only = b,
                "OpenGridOnStartup" => c.open_grid_on_startup = b,
                "RouterDefault" => c.router_default = b,
                "AlwaysOnTop" => c.always_on_top = b,
                "SystemTray" => c.tray = b,
                "ShowOnStartup" => c.show_on_startup = b,
                "LimitRemoteGain" => c.limit_remote_gain = b,
                "VirtualAsioInt32" => c.vasio_int32 = b,
                "AutoRestart" => c.auto_restart = b,
                "McpServer" => c.mcp_server = b,
                "McpPort" => c.mcp_port = v.parse().ok().filter(|&p| p >= 1024).unwrap_or(c.mcp_port),
                "MaxOutDelayMS" => c.max_out_delay_ms = v.parse().unwrap_or(500u32).clamp(500, 5000),
                _ => {}
            }
        }
        c
    }

    pub fn save(&self) {
        let b = |x: bool| x as u8;
        let text = format!(
            "SampleRate={}\nClockBuffer={}\nWdmExclusiveIn={}\nWdmExclusiveOut={}\nGridSize={}\nGridSwapped={}\nMouseWheel3dB={}\nMouseWheelReverse={}\nDisplayPresets={}\nControlSelectedPreset={}\nOpenGridOnStartup={}\nAlwaysOnTop={}\nSystemTray={}\nShowOnStartup={}\nLimitRemoteGain={}\nMaxOutDelayMS={}\nVirtualAsioInt32={}\nAutoRestart={}\nRouterDefault={}\nMcpServer={}\nMcpPort={}\n",
            self.sample_rate,
            self.clock_frames,
            b(self.wdm_exclusive_in),
            b(self.wdm_exclusive_out),
            self.grid_size,
            b(self.grid_swapped),
            b(self.wheel_3db),
            b(self.wheel_reverse),
            b(self.show_presets),
            b(self.preset_control_selected_only),
            b(self.open_grid_on_startup),
            b(self.always_on_top),
            b(self.tray),
            b(self.show_on_startup),
            b(self.limit_remote_gain),
            self.max_out_delay_ms,
            b(self.vasio_int32),
            b(self.auto_restart),
            b(self.router_default),
            b(self.mcp_server),
            self.mcp_port
        );
        let _ = std::fs::create_dir_all(nm_runtime::paths::app_dir());
        let _ = std::fs::write(path(), text);
    }

    pub fn options(&self) -> nm_runtime::Options {
        nm_runtime::Options {
            sample_rate: self.sample_rate,
            clock_frames: self.clock_frames,
            exclusive: (self.wdm_exclusive_in, self.wdm_exclusive_out),
            // Test aid: private virtual-ASIO mapping names.
            mapping_prefix: std::env::var("NM_MAPPING_PREFIX").unwrap_or_default(),
            max_out_delay_ms: self.max_out_delay_ms,
            vasio_int32: self.vasio_int32,
            auto_restart: self.auto_restart,
            ..Default::default()
        }
    }
}

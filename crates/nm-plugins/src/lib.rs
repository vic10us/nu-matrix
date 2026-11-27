//! Plugin hosting for the node canvas: VST3, VST2 and CLAP.
//!
//! * Discovery: [`find_candidates`] lists `.vst3`, `.clap` and `.dll` (VST2) files in the standard
//!   folders; each is probed in a child process ([`probe_isolated`] → [`probe_main`]) so a plugin
//!   that crashes while loading is skipped with a warning; results are cached ([`Cache`]).
//! * Instances: [`instantiate`] returns a [`Instance`] (UI thread) whose audio-thread side
//!   implements [`nm_engine::graph::NodeDsp`]. When an instance is closed its DSP is
//!   disconnected first, so a plan that still holds it passes the signal through.
//! * Editors: every format opens in the same floating window ([`shell::Shell`]) with a Bypass bar.
//!
//! Plugins run in-process. AAX is not supported: AAX plugins only load in hosts approved by
//! Avid (the host SDK is not public and the plugins are protected against other hosts).

#![allow(non_snake_case)]

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use serde::{Deserialize, Serialize};

pub mod clap;
mod host;
pub mod shell;
pub mod vst2;
pub mod vst3;

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Default)]
#[serde(rename_all = "lowercase")]
pub enum Format {
    #[default]
    Vst3,
    Vst2,
    Clap,
}

impl Format {
    pub fn label(self) -> &'static str {
        match self {
            Format::Vst3 => "VST3",
            Format::Vst2 => "VST2",
            Format::Clap => "CLAP",
        }
    }
    pub fn of_path(p: &Path) -> Option<Format> {
        match p.extension()?.to_string_lossy().to_ascii_lowercase().as_str() {
            "vst3" => Some(Format::Vst3),
            "clap" => Some(Format::Clap),
            "dll" => Some(Format::Vst2),
            _ => None,
        }
    }
    pub fn from_str(s: &str) -> Format {
        match s.to_ascii_lowercase().as_str() {
            "vst2" => Format::Vst2,
            "clap" => Format::Clap,
            _ => Format::Vst3,
        }
    }
}

/// Standard plugin folders (64-bit) of all formats, plus `VST_PATH` / `CLAP_PATH` and the VST2
/// folder in the registry.
pub fn default_dirs() -> Vec<PathBuf> {
    let mut v = Vec::new();
    let env = |k: &str| std::env::var_os(k).map(PathBuf::from);
    if let Some(c) = env("CommonProgramFiles") {
        v.push(c.join("VST3"));
        v.push(c.join("CLAP"));
        v.push(c.join("VST2"));
        v.push(c.join("Steinberg").join("VST2"));
    }
    if let Some(l) = env("LOCALAPPDATA") {
        v.push(l.join("Programs").join("Common").join("VST3"));
        v.push(l.join("Programs").join("Common").join("CLAP"));
    }
    if let Some(p) = env("ProgramFiles") {
        v.push(p.join("VSTPlugins"));
        v.push(p.join("Steinberg").join("VSTPlugins"));
    }
    for k in ["VST_PATH", "CLAP_PATH"] {
        if let Some(s) = std::env::var_os(k) {
            v.extend(std::env::split_paths(&s));
        }
    }
    if let Some(r) = vst2::registry_dir() {
        v.push(r);
    }
    let mut out: Vec<PathBuf> = Vec::new();
    for d in v {
        if d.is_dir() && !out.iter().any(|o| o.to_string_lossy().eq_ignore_ascii_case(&d.to_string_lossy())) {
            out.push(d);
        }
    }
    out
}

/// Plugin files under `dirs`: `*.vst3` bundles / files, `*.clap` and `*.dll` (recursive; a
/// bundle is not entered).
pub fn find_candidates(dirs: &[PathBuf]) -> Vec<PathBuf> {
    fn walk(p: &Path, out: &mut Vec<PathBuf>, depth: usize) {
        let Ok(rd) = std::fs::read_dir(p) else { return };
        for e in rd.flatten() {
            let path = e.path();
            if Format::of_path(&path).is_some() && (path.is_file() || path.extension().is_some_and(|x| x.eq_ignore_ascii_case("vst3"))) {
                out.push(path);
            } else if path.is_dir() && depth < 6 {
                walk(&path, out, depth + 1);
            }
        }
    }
    let mut out = Vec::new();
    for d in dirs {
        walk(d, &mut out, 0);
    }
    out.sort();
    out.dedup();
    out
}

/// One plugin class.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
pub struct PluginInfo {
    #[serde(default)]
    pub format: Format,
    /// Bundle / file path.
    pub path: String,
    /// Class id: VST3 class id (32 hex digits), VST2 unique id (8 hex digits), CLAP plugin id.
    pub cid: String,
    pub name: String,
    pub vendor: String,
    pub category: String,
    pub inputs: usize,
    pub sidechain: usize,
    pub outputs: usize,
}

/// Lists the plugin classes of a file (loads it; run it in a child process).
pub fn probe(path: &Path) -> Result<Vec<PluginInfo>, String> {
    match Format::of_path(path) {
        Some(Format::Vst3) => vst3::probe(path),
        Some(Format::Vst2) => vst2::probe(path),
        Some(Format::Clap) => clap::probe(path),
        None => Ok(Vec::new()),
    }
}

/// Child-process entry: prints the probe result of `path` as one JSON line.
pub fn probe_main(path: &Path) -> i32 {
    match probe(path) {
        Ok(v) => {
            println!("{}", serde_json::to_string(&v).unwrap());
            0
        }
        Err(e) => {
            println!("{}", serde_json::json!({ "error": e }));
            1
        }
    }
}

/// Probes `path` in a child process (`exe --nm-plugin-probe <path>`), with a timeout.
pub fn probe_isolated(exe: &Path, path: &Path, timeout: std::time::Duration) -> Result<Vec<PluginInfo>, String> {
    use std::io::Read;
    use std::process::{Command, Stdio};
    let mut cmd = Command::new(exe);
    cmd.arg("--nm-plugin-probe").arg(path).stdout(Stdio::piped()).stderr(Stdio::null()).stdin(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    let mut child = cmd.spawn().map_err(|e| e.to_string())?;
    let t0 = std::time::Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) if t0.elapsed() > timeout => {
                let _ = child.kill();
                return Err("timed out while loading".into());
            }
            Ok(None) => std::thread::sleep(std::time::Duration::from_millis(20)),
            Err(e) => return Err(e.to_string()),
        }
    }
    let mut s = String::new();
    child.stdout.take().unwrap().read_to_string(&mut s).map_err(|e| e.to_string())?;
    let line = s.lines().rev().find(|l| l.starts_with('[') || l.starts_with('{')).ok_or("crashed while loading")?;
    if let Ok(v) = serde_json::from_str::<Vec<PluginInfo>>(line) {
        return Ok(v);
    }
    let e: serde_json::Value = serde_json::from_str(line).map_err(|e| e.to_string())?;
    Err(e.get("error").and_then(|x| x.as_str()).unwrap_or("failed").to_string())
}

// ---------- scan cache ----------

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
pub struct CacheEntry {
    pub bundle: String,
    pub modified: u64,
    pub plugins: Vec<PluginInfo>,
    #[serde(default)]
    pub error: Option<String>,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
pub struct Cache {
    pub dirs: Vec<String>,
    pub entries: Vec<CacheEntry>,
}

impl Cache {
    pub fn load(path: &Path) -> Self {
        std::fs::read_to_string(path).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default()
    }
    pub fn save(&self, path: &Path) {
        let _ = std::fs::write(path, serde_json::to_string_pretty(self).unwrap());
    }
    pub fn plugins(&self) -> impl Iterator<Item = &PluginInfo> {
        self.entries.iter().flat_map(|e| e.plugins.iter())
    }
    pub fn failures(&self) -> impl Iterator<Item = (&str, &str)> {
        self.entries.iter().filter_map(|e| e.error.as_deref().map(|x| (e.bundle.as_str(), x)))
    }

    /// Rescans `dirs`, probing only new or modified files (all when `force`).
    pub fn rescan(&mut self, exe: &Path, dirs: &[PathBuf], force: bool, progress: &dyn Fn(&str)) {
        let mtime = |p: &Path| {
            let f = vst3::dll_path(p);
            std::fs::metadata(&f).and_then(|m| m.modified()).ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map(|d| d.as_secs()).unwrap_or(0)
        };
        let mut next = Vec::new();
        for b in find_candidates(dirs) {
            let key = b.to_string_lossy().into_owned();
            let m = mtime(&b);
            if !force {
                if let Some(e) = self.entries.iter().find(|e| e.bundle == key && e.modified == m) {
                    next.push(e.clone());
                    continue;
                }
            }
            progress(&key);
            let r = probe_isolated(exe, &b, std::time::Duration::from_secs(20));
            next.push(match r {
                Ok(plugins) => CacheEntry { bundle: key, modified: m, plugins, error: None },
                // A DLL that is not a plugin is not a failure.
                Err(e) if Format::of_path(&b) == Some(Format::Vst2) && e == vst2::NOT_A_PLUGIN => CacheEntry { bundle: key, modified: m, plugins: Vec::new(), error: None },
                Err(e) => CacheEntry { bundle: key, modified: m, plugins: Vec::new(), error: Some(e) },
            });
        }
        self.entries = next;
        self.dirs = dirs.iter().map(|d| d.to_string_lossy().into_owned()).collect();
    }
}

// ---------- instances ----------

/// What changed in an instance since the last poll.
#[derive(Default, Clone, Copy)]
pub struct Poll {
    pub latency_changed: bool,
    /// Parameters / state changed (save the state).
    pub dirty: bool,
    pub editor_closed: bool,
    pub bypass_clicked: bool,
}

/// A loaded plugin (UI thread).
pub trait Instance {
    fn info(&self) -> &PluginInfo;
    /// Audio-thread side.
    fn dsp(&self) -> Arc<Mutex<dyn nm_engine::graph::NodeDsp>>;
    /// Processing latency in samples.
    fn latency(&self) -> u32;
    /// Main-thread housekeeping (editor idle, plugin callbacks); call every UI frame.
    fn poll(&mut self) -> Poll;
    /// Saved state: (component / chunk, controller).
    fn state(&self) -> (Vec<u8>, Vec<u8>);
    /// Process calls that failed.
    fn errors(&self) -> u64;
    fn has_editor(&self) -> bool;
    fn editor_open(&self) -> bool;
    fn open_editor(&mut self, owner: isize, title: &str, bypass: bool) -> Result<(), String>;
    fn close_editor(&mut self);
    fn set_editor_bypass(&self, on: bool);
}

/// Loads `info` for `sample_rate` / `frames` and restores its saved state.
pub fn instantiate(info: &PluginInfo, sample_rate: u32, frames: usize, state: &[u8], state2: &[u8]) -> Result<Box<dyn Instance>, String> {
    Ok(match info.format {
        Format::Vst3 => Box::new(vst3::Plugin::new(info, sample_rate, frames, state, state2)?),
        Format::Vst2 => Box::new(vst2::Plugin::new(info, sample_rate, frames, state)?),
        Format::Clap => Box::new(clap::Plugin::new(info, sample_rate, frames, state)?),
    })
}

/// Copies plugin outputs / inputs between the node's channel slices and a plugin's channel
/// pointer arrays: main inputs first, then sidechain; unused plugin channels use `scratch`.
pub(crate) struct Io {
    pub max_frames: usize,
    pub scratch: Vec<f32>,
}

impl Io {
    pub fn new(channels: usize, max_frames: usize) -> Self {
        Self { max_frames, scratch: vec![0.0; channels.max(1) * max_frames] }
    }
    /// Scratch channel `k` (zeroed by [`Io::clear`]).
    pub fn scratch(&mut self, k: usize) -> *mut f32 {
        let k = k.min(self.scratch.len() / self.max_frames - 1);
        unsafe { self.scratch.as_mut_ptr().add(k * self.max_frames) }
    }
    pub fn clear(&mut self, channels: usize) {
        let n = (channels * self.max_frames).min(self.scratch.len());
        self.scratch[..n].fill(0.0);
    }
}

/// Base64 (standard alphabet) for plugin state in graph files.
pub mod b64 {
    const A: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

    pub fn encode(d: &[u8]) -> String {
        let mut s = String::with_capacity(d.len().div_ceil(3) * 4);
        for c in d.chunks(3) {
            let n = (c[0] as u32) << 16 | (*c.get(1).unwrap_or(&0) as u32) << 8 | *c.get(2).unwrap_or(&0) as u32;
            for k in 0..4 {
                if k <= c.len() {
                    s.push(A[(n >> (18 - 6 * k)) as usize & 63] as char);
                } else {
                    s.push('=');
                }
            }
        }
        s
    }

    pub fn decode(s: &str) -> Vec<u8> {
        let mut out = Vec::with_capacity(s.len() / 4 * 3);
        let (mut acc, mut bits) = (0u32, 0);
        for c in s.bytes() {
            let v = match c {
                b'A'..=b'Z' => c - b'A',
                b'a'..=b'z' => c - b'a' + 26,
                b'0'..=b'9' => c - b'0' + 52,
                b'+' => 62,
                b'/' => 63,
                _ => continue,
            } as u32;
            acc = acc << 6 | v;
            bits += 6;
            if bits >= 8 {
                bits -= 8;
                out.push((acc >> bits) as u8);
            }
        }
        out
    }

    #[test]
    fn round_trip() {
        for n in 0..20 {
            let d: Vec<u8> = (0..n).map(|k| (k * 37 + 5) as u8).collect();
            assert_eq!(decode(&encode(&d)), d);
        }
        assert_eq!(encode(b"Man"), "TWFu");
        assert_eq!(encode(b"Ma"), "TWE=");
    }
}

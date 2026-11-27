//! M.I.D.I. mapping: MIDI input devices (WinMM), learn, map items →
//! preset actions, and feedback to a MIDI output device.
//!
//! Items: PrevPreset (900), NextPreset (901), SelPresetRecall (902),
//! SelPresetApply (903), SelPresetMute (904), SelPresetPhase (905) — buttons; SelPresetGain (906) —
//! a fader from −100 to +24 dB; then per preset n: Recall, Apply, Mute, Phase (buttons), Gain (fader).
//! Apply / Mute / Phase toggle on the preset's counts (applied == total → unapply; muted < total →
//! mute, else unmute; same for phase).
//!
//! Learned message (clone convention): `b1` status byte, `b2` data 1, `b3` data 2 at learn time.
//! Matching uses the message type and data 1, and the channel unless `omni`. A button fires on a
//! non-zero value (Note On velocity / CC value); with `ptt` (push-to-talk) the release (zero value /
//! Note Off) fires again. Feedback (`feed1` set, output device selected) sends `b1 b2 feedOn|feedOff`
//! for buttons and the scaled gain for faders whenever the state changes.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;

use nm_persist::settings::{MidiMap, MidiMapItem};

use crate::{Runtime, Source};

pub const GAIN_MIN: f32 = -100.0;
pub const GAIN_MAX: f32 = 24.0;

/// The 327 items of VB-Audio Matrix's map, in file order.
pub fn default_items(presets: usize) -> Vec<MidiMapItem> {
    let item = |id: String| MidiMapItem { id, bytes: [0; 6], coder: 0, ptt: 0, feed1: 0, feed2: 0, omni: 0, disabled: 0, feed_on: 127, feed_off: 0 };
    let mut v: Vec<_> = ["PrevPreset", "NextPreset", "SelPresetRecall", "SelPresetApply", "SelPresetMute", "SelPresetPhase", "SelPresetGain"].iter().map(|s| item(s.to_string())).collect();
    for n in 1..=presets {
        for a in ["Recall", "Apply", "Mute", "Phase", "Gain"] {
            v.push(item(format!("Preset#{n}{a}")));
        }
    }
    v
}

/// Ensures the map has every item (keeps learned ones).
pub fn complete(map: &mut MidiMap, presets: usize) {
    for d in default_items(presets) {
        if !map.items.iter().any(|i| i.id == d.id) {
            map.items.push(d);
        }
    }
}

/// What an item does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Target {
    Prev,
    Next,
    /// `None` = the selected preset.
    Recall(Option<usize>),
    Apply(Option<usize>),
    Mute(Option<usize>),
    Phase(Option<usize>),
    Gain(Option<usize>),
}

impl Target {
    pub fn of(id: &str) -> Option<Self> {
        Some(match id {
            "PrevPreset" => Self::Prev,
            "NextPreset" => Self::Next,
            "SelPresetRecall" => Self::Recall(None),
            "SelPresetApply" => Self::Apply(None),
            "SelPresetMute" => Self::Mute(None),
            "SelPresetPhase" => Self::Phase(None),
            "SelPresetGain" => Self::Gain(None),
            _ => {
                let r = id.strip_prefix("Preset#")?;
                let digits: String = r.chars().take_while(|c| c.is_ascii_digit()).collect();
                let n = digits.parse::<usize>().ok()?.checked_sub(1)?;
                match &r[digits.len()..] {
                    "Recall" => Self::Recall(Some(n)),
                    "Apply" => Self::Apply(Some(n)),
                    "Mute" => Self::Mute(Some(n)),
                    "Phase" => Self::Phase(Some(n)),
                    "Gain" => Self::Gain(Some(n)),
                    _ => return None,
                }
            }
        })
    }
    pub fn is_fader(self) -> bool {
        matches!(self, Self::Gain(_))
    }
}

/// A short MIDI message.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Msg {
    pub status: u8,
    pub d1: u8,
    pub d2: u8,
}

impl Msg {
    pub fn from_u32(m: u32) -> Self {
        Self { status: m as u8, d1: (m >> 8) as u8 & 0x7f, d2: (m >> 16) as u8 & 0x7f }
    }
    fn kind(self) -> u8 {
        self.status & 0xf0
    }
    /// Note Off counts as a zero-value Note On.
    fn norm(self) -> Self {
        if self.kind() == 0x80 { Self { status: 0x90 | (self.status & 0x0f), d1: self.d1, d2: 0 } } else { self }
    }
}

/// Splits a raw MIDI byte stream (VBAN serial payload) into short messages (running status
/// supported, SysEx and real-time bytes skipped).
pub fn parse_bytes(b: &[u8]) -> Vec<Msg> {
    let mut out = Vec::new();
    let (mut status, mut data) = (0u8, Vec::new());
    let mut sysex = false;
    for &x in b {
        if x >= 0xf8 {
            continue;
        }
        if x == 0xf0 {
            sysex = true;
            continue;
        }
        if x == 0xf7 {
            sysex = false;
            continue;
        }
        if sysex {
            continue;
        }
        if x & 0x80 != 0 {
            status = x;
            data.clear();
            continue;
        }
        if status < 0x80 || status >= 0xf0 {
            continue;
        }
        data.push(x);
        let need = if matches!(status & 0xf0, 0xC0 | 0xD0) { 1 } else { 2 };
        if data.len() == need {
            out.push(Msg { status, d1: data[0], d2: data.get(1).copied().unwrap_or(0) });
            data.clear();
        }
    }
    out
}

pub fn matches(item: &MidiMapItem, m: Msg) -> bool {
    let m = m.norm();
    let (s, d1) = (item.bytes[0], item.bytes[1]);
    if item.disabled != 0 || s < 0x80 {
        return false;
    }
    let s = if s & 0xf0 == 0x80 { 0x90 | (s & 0x0f) } else { s };
    if s & 0xf0 != m.kind() || d1 != m.d1 {
        return false;
    }
    item.omni != 0 || s & 0x0f == m.status & 0x0f
}

/// The command(s) an item runs for an incoming value, or `None`.
pub fn action(rt: &Runtime, item: &MidiMapItem, value: u8) -> Option<String> {
    let t = Target::of(&item.id)?;
    let sel = rt.selected_preset;
    let n_presets = rt.interp.presets.len();
    let k = |p: Option<usize>| p.unwrap_or(sel).min(n_presets - 1);
    if t.is_fader() {
        let Target::Gain(p) = t else { unreachable!() };
        let g = GAIN_MIN + (GAIN_MAX - GAIN_MIN) * value as f32 / 127.0;
        return Some(format!("PresetPatch[{}].Gain = {:.1};", k(p) + 1, g));
    }
    let pressed = value > 0;
    if !pressed && item.ptt == 0 {
        return None;
    }
    let st = |p: Option<usize>| rt.interp.presets[k(p)].state(&rt.grid);
    Some(match t {
        Target::Prev => format!("PresetPatch[{}].Select;", sel.saturating_sub(1) + 1),
        Target::Next => format!("PresetPatch[{}].Select;", (sel + 1).min(n_presets - 1) + 1),
        Target::Recall(p) => format!("PresetPatch[{}].Recall;", k(p) + 1),
        Target::Apply(p) => {
            let s = st(p);
            format!("PresetPatch[{}].{};", k(p) + 1, if s.total > 0 && s.applied == s.total { "Unapply" } else { "Apply" })
        }
        Target::Mute(p) => {
            let s = st(p);
            format!("PresetPatch[{}].Mute = {};", k(p) + 1, (s.muted < s.total) as i32)
        }
        Target::Phase(p) => {
            let s = st(p);
            format!("PresetPatch[{}].Phase = {};", k(p) + 1, (s.phased < s.total) as i32)
        }
        Target::Gain(_) => unreachable!(),
    })
}

/// Feedback value of an item (`None` = no feedback for it).
pub fn feedback(rt: &Runtime, item: &MidiMapItem) -> Option<u8> {
    let t = Target::of(&item.id)?;
    let sel = rt.selected_preset;
    let k = |p: Option<usize>| p.unwrap_or(sel).min(rt.interp.presets.len() - 1);
    let on = |b: bool| if b { item.feed_on.clamp(0, 127) as u8 } else { item.feed_off.clamp(0, 127) as u8 };
    Some(match t {
        Target::Prev | Target::Next => return None,
        Target::Recall(p) => on(p.is_none_or(|n| n == sel)),
        Target::Apply(p) => {
            let s = rt.interp.presets[k(p)].state(&rt.grid);
            on(s.total > 0 && s.applied == s.total)
        }
        Target::Mute(p) => {
            let s = rt.interp.presets[k(p)].state(&rt.grid);
            on(s.total > 0 && s.muted == s.total)
        }
        Target::Phase(p) => {
            let s = rt.interp.presets[k(p)].state(&rt.grid);
            on(s.total > 0 && s.phased == s.total)
        }
        Target::Gain(p) => (((rt.interp.presets[k(p)].gain - GAIN_MIN) / (GAIN_MAX - GAIN_MIN)).clamp(0.0, 1.0) * 127.0).round() as u8,
    })
}

// ------------------------------------------------------------------ Router canvas bindings

/// Wire gain range of a MIDI fader (0 → −60 dB, 127 → +12 dB).
pub const WIRE_DB: (f32, f32) = (-60.0, 12.0);
/// Mixer trim range of a MIDI fader.
pub const TRIM_DB: (f32, f32) = (-30.0, 12.0);

fn status_norm(s: u8) -> u8 {
    if s & 0xf0 == 0x80 { 0x90 | (s & 0x0f) } else { s }
}

pub fn binding_matches(b: &nm_graph::MidiBinding, m: Msg) -> bool {
    let m = m.norm();
    let s = status_norm(b.status);
    s & 0xf0 == m.kind() && b.d1 == m.d1 && (b.omni || s & 0x0f == m.status & 0x0f)
}

fn scale(v: u8, (lo, hi): (f32, f32)) -> f32 {
    lo + (hi - lo) * v as f32 / 127.0
}

fn unscale(x: f32, (lo, hi): (f32, f32)) -> u8 {
    (((x - lo) / (hi - lo)).clamp(0.0, 1.0) * 127.0).round() as u8
}

/// Applies a bound control to the canvas. Buttons toggle on press (and again on release with
/// push-to-talk); faders set the value.
pub fn router_action(rt: &mut Runtime, b: &nm_graph::MidiBinding, value: u8) {
    use nm_graph::{Kind, MidiTarget as T};
    let pressed = value > 0;
    if !b.target.is_fader() && !pressed && !b.ptt {
        return;
    }
    let wire = b.target.resolve_wire(&rt.router.graph);
    let what = b.target.describe(&rt.router.graph);
    match &b.target {
        T::WireGain { .. } => {
            if let Some(w) = wire {
                rt.router_set_gain(w, (scale(value, WIRE_DB) * 2.0).round() / 2.0);
            }
        }
        T::WireMute { .. } => {
            if let Some(w) = wire {
                let on = !rt.router.graph.wire(w).unwrap().muted;
                rt.router_set_wire_mute(w, on);
            }
        }
        T::WirePhase { .. } => {
            if let Some(w) = wire {
                let on = !rt.router.graph.wire(w).unwrap().phase;
                rt.router_set_wire_phase(w, on);
            }
        }
        T::WireSolo { .. } => {
            if let Some(x) = wire.and_then(|w| rt.router.graph.wire_mut(w)) {
                x.solo = !x.solo;
                rt.router_changed();
            }
        }
        T::NodeMute { node } | T::NodeSolo { node } | T::NodeBypass { node } => {
            if let Some(n) = rt.router.graph.node_mut(*node) {
                let f = match &b.target {
                    T::NodeMute { .. } => &mut n.muted,
                    T::NodeSolo { .. } => &mut n.solo,
                    _ => &mut n.bypass,
                };
                *f = !*f;
                rt.router_changed();
            }
        }
        T::MixerTrim { node } | T::MixerPick { node } | T::MixerInputMute { node, .. } | T::MixerInputSolo { node, .. } => {
            let target = b.target.clone();
            if let Some(Kind::Mixer { trim_db, pick, inputs, mutes, solos, .. }) = rt.router.graph.node_mut(*node).map(|n| &mut n.kind) {
                match target {
                    T::MixerTrim { .. } => *trim_db = (scale(value, TRIM_DB) * 2.0).round() / 2.0,
                    T::MixerPick { .. } => *pick = (value as usize * *inputs / 128).min(inputs.saturating_sub(1)),
                    T::MixerInputMute { input, .. } => {
                        if let Some(m) = mutes.get_mut(input) {
                            *m = !*m;
                        }
                    }
                    T::MixerInputSolo { input, .. } => {
                        if let Some(m) = solos.get_mut(input) {
                            *m = !*m;
                        }
                    }
                    _ => {}
                }
                rt.router_changed();
            }
        }
        T::MuteAll => {
            rt.router.graph.prefs.mute_all = !rt.router.graph.prefs.mute_all;
            rt.router_changed();
        }
        T::Preset { name } => {
            if pressed {
                let p = crate::router::preset_dir(&rt.dir).join(format!("{name}.json"));
                if let Err(e) = rt.router_load_preset_file(&p) {
                    rt.log.push(Source::Midi, &format!("Router preset {name}: {e}"));
                }
            }
        }
    }
    rt.log.push(Source::Midi, &format!("Router: {what} ({value})"));
}

/// Feedback value of a binding (`None`: the target is gone).
pub fn router_feedback(rt: &Runtime, b: &nm_graph::MidiBinding) -> Option<u8> {
    use nm_graph::{Kind, MidiTarget as T};
    let g = &rt.router.graph;
    let on = |x: bool| if x { 127 } else { 0 };
    let w = || b.target.resolve_wire(g).and_then(|w| g.wire(w));
    let mixer = |n: &u32| g.node(*n).and_then(|n| if let Kind::Mixer { trim_db, pick, inputs, mutes, solos, .. } = &n.kind { Some((*trim_db, *pick, *inputs, mutes.clone(), solos.clone())) } else { None });
    Some(match &b.target {
        T::WireGain { .. } => unscale(w()?.gain_db, WIRE_DB),
        T::WireMute { .. } => on(w()?.muted),
        T::WireSolo { .. } => on(w()?.solo),
        T::WirePhase { .. } => on(w()?.phase),
        T::NodeMute { node } => on(g.node(*node)?.muted),
        T::NodeSolo { node } => on(g.node(*node)?.solo),
        T::NodeBypass { node } => on(g.node(*node)?.bypass),
        T::MixerTrim { node } => unscale(mixer(node)?.0, TRIM_DB),
        T::MixerPick { node } => {
            let (_, pick, inputs, _, _) = mixer(node)?;
            ((pick * 128 + 64) / inputs.max(1)).min(127) as u8
        }
        T::MixerInputMute { node, input } => on(*mixer(node)?.3.get(*input)?),
        T::MixerInputSolo { node, input } => on(*mixer(node)?.4.get(*input)?),
        T::MuteAll => on(g.prefs.mute_all),
        T::Preset { name } => on(g.preset == *name),
    })
}

/// Handles one incoming message: learn, or run the matching items. Returns the commands run.
pub fn handle(rt: &mut Runtime, m: Msg) -> Vec<String> {
    if m.status < 0x80 || m.status >= 0xf0 {
        return Vec::new();
    }
    if let Some(target) = rt.router_midi_learn.take() {
        let what = target.describe(&rt.router.graph);
        let fader = target.is_fader();
        let g = &mut rt.router.graph;
        g.midi.retain(|b| b.target != target);
        g.midi.push(nm_graph::MidiBinding { target, status: status_norm(m.status), d1: m.d1, ptt: false, omni: false, feedback: true });
        rt.log.push(Source::Midi, &format!("Learn Router {what} = {:02X} {:02X}{}", m.status, m.d1, if fader { " (fader)" } else { "" }));
        rt.router.schedule_save();
        return Vec::new();
    }
    let bound: Vec<nm_graph::MidiBinding> = rt.router.graph.midi.iter().filter(|b| binding_matches(b, m)).cloned().collect();
    for b in &bound {
        router_action(rt, b, m.norm().d2);
    }
    if let Some(idx) = rt.midi_learn.take() {
        if let Some(item) = rt.settings.midi_map.items.get_mut(idx) {
            item.bytes = [m.status, m.d1, m.d2, 0, 0, 0];
            rt.log.push(Source::Midi, &format!("Learn {} = {:02X} {:02X} {:02X}", item.id, m.status, m.d1, m.d2));
            rt.dirty = true;
            rt.revision += 1;
        }
        return Vec::new();
    }
    let cmds: Vec<String> = rt.settings.midi_map.items.iter().filter(|i| matches(i, m)).filter_map(|i| action(rt, i, m.norm().d2)).collect();
    for c in &cmds {
        rt.command(Source::Midi, c);
    }
    cmds
}

// ------------------------------------------------------------------ devices (WinMM)

#[cfg(windows)]
mod winmm {
    use windows_sys::Win32::Media::Audio::*;

    pub fn input_names() -> Vec<String> {
        (0..unsafe { midiInGetNumDevs() })
            .map(|i| {
                let mut c: MIDIINCAPSW = unsafe { std::mem::zeroed() };
                unsafe { midiInGetDevCapsW(i as usize, &mut c, std::mem::size_of::<MIDIINCAPSW>() as u32) };
                let n = c.szPname;
                String::from_utf16_lossy(&n[..n.iter().position(|&x| x == 0).unwrap_or(n.len())])
            })
            .collect()
    }

    pub fn output_names() -> Vec<String> {
        (0..unsafe { midiOutGetNumDevs() })
            .map(|i| {
                let mut c: MIDIOUTCAPSW = unsafe { std::mem::zeroed() };
                unsafe { midiOutGetDevCapsW(i as usize, &mut c, std::mem::size_of::<MIDIOUTCAPSW>() as u32) };
                let n = c.szPname;
                String::from_utf16_lossy(&n[..n.iter().position(|&x| x == 0).unwrap_or(n.len())])
            })
            .collect()
    }

    unsafe extern "system" fn callback(_h: HMIDIIN, msg: u32, inst: usize, p1: usize, _p2: usize) {
        if msg == 0x3C3 {
            // MIM_DATA
            // SAFETY: `inst` is the sender leaked for the lifetime of the open device.
            let tx = unsafe { &*(inst as *const std::sync::mpsc::Sender<u32>) };
            let _ = tx.send(p1 as u32);
        }
    }

    pub struct In {
        h: HMIDIIN,
        tx: *mut std::sync::mpsc::Sender<u32>,
    }
    unsafe impl Send for In {}

    impl In {
        pub fn open(index: u32, tx: std::sync::mpsc::Sender<u32>) -> Option<Self> {
            let tx = Box::into_raw(Box::new(tx));
            let mut h: HMIDIIN = std::ptr::null_mut();
            let r = unsafe { midiInOpen(&mut h, index, callback as *const () as usize, tx as usize, CALLBACK_FUNCTION) };
            if r != 0 {
                drop(unsafe { Box::from_raw(tx) });
                return None;
            }
            unsafe { midiInStart(h) };
            Some(Self { h, tx })
        }
    }

    impl Drop for In {
        fn drop(&mut self) {
            unsafe {
                midiInStop(self.h);
                midiInReset(self.h);
                midiInClose(self.h);
                drop(Box::from_raw(self.tx));
            }
        }
    }

    pub struct Out(HMIDIOUT);
    unsafe impl Send for Out {}

    impl Out {
        pub fn open(index: u32) -> Option<Self> {
            let mut h: HMIDIOUT = std::ptr::null_mut();
            (unsafe { midiOutOpen(&mut h, index, 0, 0, 0) } == 0).then_some(Self(h))
        }
        pub fn send(&self, b: [u8; 3]) {
            unsafe { midiOutShortMsg(self.0, u32::from_le_bytes([b[0], b[1], b[2], 0])) };
        }
    }

    impl Drop for Out {
        fn drop(&mut self) {
            unsafe {
                midiOutReset(self.0);
                midiOutClose(self.0);
            }
        }
    }
}

#[cfg(windows)]
pub use winmm::{input_names, output_names};

/// Running MIDI I/O: input devices feed [`handle`]; feedback goes to the output device.
pub struct Midi {
    pub config: (String, String, String),
    pub errors: Vec<String>,
    quit: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl Drop for Midi {
    fn drop(&mut self) {
        self.quit.store(true, Ordering::Release);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

fn selected(name: &str) -> bool {
    !name.is_empty() && name != "-"
}

/// Device names currently configured: (input, extra input, output).
pub fn configured(rt: &Runtime) -> (String, String, String) {
    (rt.settings.midi_in[0].clone(), rt.settings.midi_in[1].clone(), rt.settings.midi_out.clone())
}

#[cfg(windows)]
pub fn spawn(rt: Arc<Mutex<Runtime>>) -> Midi {
    let config = configured(&rt.lock().unwrap());
    let (tx, rx): (Sender<u32>, Receiver<u32>) = mpsc::channel();
    let mut errors = Vec::new();
    let ins = input_names();
    let mut opened = Vec::new();
    for name in [&config.0, &config.1] {
        if !selected(name) {
            continue;
        }
        match ins.iter().position(|n| n == name).and_then(|i| winmm::In::open(i as u32, tx.clone())) {
            Some(d) => opened.push(d),
            None => errors.push(format!("MIDI input {name:?} cannot be opened")),
        }
    }
    let out = if selected(&config.2) {
        let o = output_names().iter().position(|n| *n == config.2).and_then(|i| winmm::Out::open(i as u32));
        if o.is_none() {
            errors.push(format!("MIDI output {:?} cannot be opened", config.2));
        }
        o
    } else {
        None
    };
    let quit = Arc::new(AtomicBool::new(false));
    let q = quit.clone();
    let thread = std::thread::Builder::new()
        .name("midi".into())
        .spawn(move || {
            let _keep = opened;
            let mut sent: Vec<Option<u8>> = Vec::new();
            let mut last_rev = u64::MAX;
            let mut sent_router: std::collections::HashMap<(u8, u8), u8> = Default::default();
            let mut last_router = u64::MAX;
            while !q.load(Ordering::Acquire) {
                let first = rx.recv_timeout(Duration::from_millis(50));
                let mut msgs: Vec<u32> = first.into_iter().collect();
                msgs.extend(rx.try_iter());
                let mut r = rt.lock().unwrap();
                for m in msgs {
                    handle(&mut r, Msg::from_u32(m));
                }
                // Router bindings: feedback on canvas changes.
                if let Some(o) = &out {
                    if r.router.revision != last_router {
                        last_router = r.router.revision;
                        for b in r.router.graph.midi.iter().filter(|b| b.feedback) {
                            if let Some(v) = router_feedback(&r, b) {
                                if sent_router.get(&(b.status, b.d1)) != Some(&v) {
                                    o.send([b.status, b.d1, v]);
                                    sent_router.insert((b.status, b.d1), v);
                                }
                            }
                        }
                    }
                }
                // Feedback on state changes.
                if let Some(o) = &out {
                    if r.revision != last_rev {
                        last_rev = r.revision;
                        sent.resize(r.settings.midi_map.items.len(), None);
                        for (k, item) in r.settings.midi_map.items.iter().enumerate() {
                            if item.feed1 == 0 || item.bytes[0] < 0x80 || item.disabled != 0 {
                                continue;
                            }
                            let v = feedback(&r, item);
                            if v.is_some() && v != sent[k] {
                                let s = if item.bytes[0] & 0xf0 == 0x80 { 0x90 | (item.bytes[0] & 0x0f) } else { item.bytes[0] };
                                o.send([s, item.bytes[1], v.unwrap()]);
                                sent[k] = v;
                            }
                        }
                    }
                }
            }
        })
        .expect("midi thread");
    Midi { config, errors, quit, thread: Some(thread) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_map_has_327_items() {
        let d = default_items(64);
        assert_eq!(d.len(), 327);
        assert_eq!(d[7].id, "Preset#1Recall");
        assert_eq!(Target::of("Preset#12Phase"), Some(Target::Phase(Some(11))));
        assert_eq!(Target::of("SelPresetGain"), Some(Target::Gain(None)));
    }

    #[test]
    fn byte_stream_parsing() {
        let m = parse_bytes(&[0x90, 60, 100, 61, 0, 0xF8, 0xB1, 7, 64, 0xF0, 1, 2, 0xF7, 0xC0, 5]);
        assert_eq!(m, vec![
            Msg { status: 0x90, d1: 60, d2: 100 },
            Msg { status: 0x90, d1: 61, d2: 0 },
            Msg { status: 0xB1, d1: 7, d2: 64 },
            Msg { status: 0xC0, d1: 5, d2: 0 },
        ]);
    }

    #[test]
    fn matching_rules() {
        let mut it = default_items(1).remove(0);
        it.bytes = [0x93, 60, 100, 0, 0, 0];
        assert!(matches(&it, Msg { status: 0x93, d1: 60, d2: 1 }));
        assert!(matches(&it, Msg { status: 0x83, d1: 60, d2: 0 }), "note off = note on with 0");
        assert!(!matches(&it, Msg { status: 0x92, d1: 60, d2: 1 }));
        it.omni = 1;
        assert!(matches(&it, Msg { status: 0x92, d1: 60, d2: 1 }));
        assert!(!matches(&it, Msg { status: 0xB2, d1: 60, d2: 1 }));
    }
}

#[cfg(test)]
mod router_tests {
    use super::*;
    use nm_graph::{Graph, MidiBinding, MidiTarget};

    #[test]
    fn router_bindings_learn_and_act() {
        let dir = std::env::temp_dir().join(format!("nm-midi-router-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let mut rt = Runtime::new(nm_persist::Settings::from_xml(crate::DEFAULT_SETTINGS).unwrap(), crate::Options::default(), dir);
        let mix = rt.router.graph.add_helper(Graph::new_mixer(2), 0.0, 0.0);
        // Learn: the next message binds the target.
        rt.router_midi_learn = Some(MidiTarget::NodeMute { node: mix });
        handle(&mut rt, Msg { status: 0x91, d1: 36, d2: 100 });
        assert_eq!(rt.router.graph.midi.len(), 1);
        handle(&mut rt, Msg { status: 0x91, d1: 36, d2: 100 });
        assert!(rt.router.graph.node(mix).unwrap().muted);
        handle(&mut rt, Msg { status: 0x81, d1: 36, d2: 0 }); // release without push-to-talk: no change
        assert!(rt.router.graph.node(mix).unwrap().muted);
        assert!(!binding_matches(&rt.router.graph.midi[0], Msg { status: 0x92, d1: 36, d2: 1 }), "other channel");
        // Push-to-talk: release toggles back.
        rt.router.graph.midi[0].ptt = true;
        handle(&mut rt, Msg { status: 0x81, d1: 36, d2: 0 });
        assert!(!rt.router.graph.node(mix).unwrap().muted);
        // A fader on the trim (any channel), with feedback.
        rt.router.graph.midi.push(MidiBinding { target: MidiTarget::MixerTrim { node: mix }, status: 0xB0, d1: 7, ptt: false, omni: true, feedback: true });
        handle(&mut rt, Msg { status: 0xB3, d1: 7, d2: 127 });
        let b = rt.router.graph.midi[1].clone();
        assert_eq!(router_feedback(&rt, &b), Some(127));
        assert!(matches!(rt.router.graph.node(mix).unwrap().kind, nm_graph::Kind::Mixer { trim_db, .. } if trim_db == 12.0));
    }
}

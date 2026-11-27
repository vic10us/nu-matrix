//! Starting-point templates (nu-router spec, "First launch"): pre-wired graphs with device roles
//! the user maps to their own devices. Processing steps are empty plugin slots.

use std::collections::HashMap;

use crate::{DeviceInfo, End, Graph, Id, Kind, Side};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Role {
    /// A device that produces audio (microphone, interface input).
    Source,
    /// A device that plays audio (headphones, speakers).
    Destination,
    /// A running application's audio.
    App,
    /// A virtual device other apps select (chat app microphone, streaming app input).
    Virtual,
}

pub struct RoleSpec {
    pub key: &'static str,
    pub label: &'static str,
    pub role: Role,
}

pub struct Template {
    pub key: &'static str,
    pub name: &'static str,
    pub desc: &'static str,
    pub roles: &'static [RoleSpec],
}

/// What the user picked for a role.
#[derive(Clone, Debug)]
pub enum Pick {
    Device(DeviceInfo),
    App { exe: String, name: String },
}

const fn r(key: &'static str, label: &'static str, role: Role) -> RoleSpec {
    RoleSpec { key, label, role }
}

pub const TEMPLATES: &[Template] = &[
    Template { key: "blank", name: "Blank", desc: "Only the devices you choose, no connections", roles: &[] },
    Template {
        key: "voice",
        name: "Voice chat",
        desc: "Mic through a processing chain to a chat app; game and music to headphones",
        roles: &[r("mic", "Microphone", Role::Source), r("chat", "Chat app input (virtual device)", Role::Virtual), r("hp", "Headphones", Role::Destination), r("game", "Game", Role::App), r("music", "Music", Role::App)],
    },
    Template {
        key: "stream",
        name: "Streaming",
        desc: "Mic, game and music into a stream mix for the streaming app, plus a monitor mix to headphones",
        roles: &[r("mic", "Microphone", Role::Source), r("game", "Game", Role::App), r("music", "Music", Role::App), r("obs", "Streaming app input (virtual device)", Role::Virtual), r("hp", "Headphones", Role::Destination)],
    },
    Template {
        key: "podcast",
        name: "Podcast and recording",
        desc: "Two mics to a recording app, with a monitor mix to headphones",
        roles: &[r("mic1", "Microphone 1", Role::Source), r("mic2", "Microphone 2", Role::Source), r("rec", "Recording app input (virtual device)", Role::Virtual), r("hp", "Headphones", Role::Destination)],
    },
    Template {
        key: "micproc",
        name: "Mic processing",
        desc: "Mic through EQ and compressor slots to a virtual mic any app can select",
        roles: &[r("mic", "Microphone", Role::Source), r("vmic", "Virtual microphone", Role::Virtual)],
    },
];

pub fn find(key: &str) -> Option<&'static Template> {
    TEMPLATES.iter().find(|t| t.key == key)
}

/// Builds a template into `g` (which should be empty). Roles without a pick are left out.
pub fn build(g: &mut Graph, key: &str, picks: &HashMap<String, Pick>) {
    let place = |g: &mut Graph, role: &str, x: f32, y: f32| -> Option<Id> {
        Some(match picks.get(role)? {
            Pick::Device(d) => g.add_device(d, x, y),
            Pick::App { exe, name } => g.add_app(exe, name, x, y),
        })
    };
    let wire = |g: &mut Graph, a: Option<Id>, b: Option<Id>, to_port: usize| {
        let (Some(a), Some(b)) = (a, b) else { return };
        let Some(fp) = g.node(a).and_then(|n| n.outs.first()).map(|p| p.id) else { return };
        let ch = g.node(a).unwrap().outs[0].ch.len();
        let tp = match g.node(b).and_then(|n| n.ins.get(to_port)) {
            Some(p) if !g.node(b).unwrap().is_device() => p.id,
            _ => match g.pick_port(b, Side::In, ch) {
                Some(p) => p,
                None => return,
            },
        };
        let (f, t) = (End { node: a, port: fp }, End { node: b, port: tp });
        if g.check((f, Side::Out), (t, Side::In)).is_ok() {
            g.connect(f, t, 0.0);
        }
    };
    match key {
        "voice" => {
            let mic = place(g, "mic", 60.0, 50.0);
            let s1 = Some(g.add_helper(Kind::Slot, 360.0, 50.0));
            let s2 = Some(g.add_helper(Kind::Slot, 640.0, 50.0));
            let chat = place(g, "chat", 940.0, 50.0);
            let game = place(g, "game", 60.0, 330.0);
            let music = place(g, "music", 60.0, 450.0);
            let hp = place(g, "hp", 940.0, 330.0);
            wire(g, mic, s1, 0);
            wire(g, s1, s2, 0);
            wire(g, s2, chat, 0);
            wire(g, game, hp, 0);
            wire(g, music, hp, 0);
        }
        "stream" => {
            let mic = place(g, "mic", 60.0, 40.0);
            let game = place(g, "game", 60.0, 250.0);
            let music = place(g, "music", 60.0, 370.0);
            let sl = Some(g.add_helper(Kind::Slot, 360.0, 40.0));
            let sm = g.add_helper(Graph::new_mixer(4), 640.0, 120.0);
            let mm = g.add_helper(Graph::new_mixer(4), 640.0, 360.0);
            g.node_mut(sm).unwrap().name = "Stream mix".into();
            g.node_mut(mm).unwrap().name = "Monitor mix".into();
            let obs = place(g, "obs", 960.0, 120.0);
            let hp = place(g, "hp", 960.0, 380.0);
            wire(g, mic, sl, 0);
            wire(g, sl, Some(sm), 0);
            wire(g, game, Some(sm), 1);
            wire(g, music, Some(sm), 2);
            wire(g, game, Some(mm), 0);
            wire(g, music, Some(mm), 1);
            wire(g, sl, Some(mm), 2);
            wire(g, Some(sm), obs, 0);
            wire(g, Some(mm), hp, 0);
        }
        "podcast" => {
            let m1 = place(g, "mic1", 60.0, 40.0);
            let m2 = place(g, "mic2", 60.0, 260.0);
            let jn = g.add_helper(Kind::Join, 380.0, 60.0);
            let mm = g.add_helper(Graph::new_mixer(2), 380.0, 280.0);
            g.node_mut(mm).unwrap().name = "Monitor mix".into();
            let rec = place(g, "rec", 700.0, 60.0);
            let hp = place(g, "hp", 700.0, 300.0);
            wire(g, m1, Some(jn), 0);
            wire(g, m2, Some(jn), 1);
            wire(g, Some(jn), rec, 0);
            wire(g, m1, Some(mm), 0);
            wire(g, m2, Some(mm), 1);
            wire(g, Some(mm), hp, 0);
        }
        "micproc" => {
            let mic = place(g, "mic", 60.0, 60.0);
            let s1 = Some(g.add_helper(Kind::Slot, 360.0, 60.0));
            let s2 = Some(g.add_helper(Kind::Slot, 640.0, 60.0));
            let v = place(g, "vmic", 920.0, 60.0);
            wire(g, mic, s1, 0);
            wire(g, s1, s2, 0);
            wire(g, s2, v, 0);
        }
        _ => {}
    }
    if let Some(t) = find(key) {
        if key != "blank" {
            g.preset = t.name.into();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use nm_core::Topology;

    #[test]
    fn streaming_template_wires_through_mixers() {
        let mut g = Graph::default();
        let d = |s: &str, p, a| Pick::Device(DeviceInfo { slot: Topology::slot_index(s).unwrap(), name: s.into(), online: true, produces: p, accepts: a, ..Default::default() });
        let picks = HashMap::from([
            ("mic".to_string(), d("ASIO128", 18, 2)),
            ("game".to_string(), Pick::App { exe: "game.exe".into(), name: "Game".into() }),
            ("obs".to_string(), d("VAIO1", 8, 8)),
            ("hp".to_string(), d("WIN1.OUT", 0, 2)),
        ]);
        build(&mut g, "stream", &picks);
        assert_eq!(g.nodes.len(), 7); // music left out
        assert_eq!(g.wires.len(), 7);
        assert_eq!(g.preset, "Streaming");
        assert!(g.feedback_wires().is_empty());
    }
}

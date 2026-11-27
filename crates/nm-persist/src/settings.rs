//! `VBAudioMatrixSettings` (settings / last-settings / default files), grid files, VBAN
//! configuration and MIDI map sections.

use std::fmt::Write as _;

use crate::scan::{Element, elements, section};

pub const XML_HEADER: &str = "<?xml version=\"1.0\" encoding=\"utf-8\"?>\n";

#[derive(Debug, Clone, PartialEq)]
pub struct OptionDev {
    pub mme: i32,
    pub wdm: i32,
    pub ks: i32,
    pub asio: i32,
}

/// Output-delay settings shared by every slot element.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct OutDelay {
    pub on: i32,
    pub ms: f32,
}

#[derive(Debug, Clone, PartialEq)]
pub enum SlotEntry {
    Clock { uniq: String, master: i32, name: String, label: String },
    /// Physical ASIO device (`type='256'`).
    AsioDevice { uniq: String, master: i32, color: i32, guid: String, name: String, delay: OutDelay, reset_resync: i32, label: String },
    /// Physical MME / WDM / KS device (`type` = 1 / 4 / 8).
    WinDevice { uniq: String, master: i32, driver_type: i32, color: i32, name: String, delay: OutDelay, label: String },
    Vban { uniq: String, color: i32, online: i32, name: String, delay: OutDelay, label: String },
    VirtualAsio { uniq: String, color: i32, online: i32, latency: i32, name: String, delay: OutDelay, label: String },
    Vaio { uniq: String, color: i32, online: i32, name: String, delay: OutDelay, label: String },
}

impl SlotEntry {
    pub fn uniq(&self) -> &str {
        match self {
            Self::Clock { uniq, .. }
            | Self::AsioDevice { uniq, .. }
            | Self::WinDevice { uniq, .. }
            | Self::Vban { uniq, .. }
            | Self::VirtualAsio { uniq, .. }
            | Self::Vaio { uniq, .. } => uniq,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct GridPoint {
    pub slot_in: String,
    /// 1-based.
    pub input: i32,
    pub slot_out: String,
    /// 1-based.
    pub output: i32,
    pub db: f32,
    pub mute: bool,
    pub phase: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub enum PointName {
    Input { slot: String, channel: i32, name: String },
    Output { slot: String, channel: i32, name: String },
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct GridData {
    pub names: Vec<PointName>,
    pub points: Vec<GridPoint>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct MidiMapItem {
    pub id: String,
    pub bytes: [u8; 6],
    pub coder: i32,
    pub ptt: i32,
    pub feed1: i32,
    pub feed2: i32,
    pub omni: i32,
    pub disabled: i32,
    pub feed_on: i32,
    pub feed_off: i32,
}

#[derive(Debug, Clone, PartialEq)]
pub enum MidiMapMsg {
    FeedOn { id: String, msg: String },
    FeedOff { id: String, msg: String },
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct MidiMap {
    pub name: String,
    pub items: Vec<MidiMapItem>,
    pub msgs: Vec<MidiMapMsg>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct VbanStreamIn { pub index: i32, pub status: i32, pub name: String, pub ip: String, pub port: i32, pub nq: i32 }
#[derive(Debug, Clone, PartialEq)]
pub struct VbanDataIn { pub index: i32, pub status: i32, pub name: String, pub ip: String, pub port: i32 }
#[derive(Debug, Clone, PartialEq)]
pub struct VbanCommandIn { pub index: i32, pub status: i32, pub name: String, pub mouse: i32, pub ip: String, pub port: i32 }
#[derive(Debug, Clone, PartialEq)]
pub struct VbanStreamOut { pub index: i32, pub status: i32, pub name: String, pub ip: String, pub port: i32, pub sample_rate: i32, pub channels: i32, pub nq: i32, pub format: i32 }
#[derive(Debug, Clone, PartialEq)]
pub struct VbanDataOut { pub index: i32, pub source: i32, pub status: i32, pub name: String, pub ip: String, pub port: i32 }
#[derive(Debug, Clone, PartialEq)]
pub struct VbanFrameOut { pub index: i32, pub source: i32, pub status: i32, pub name: String, pub ip: String, pub port: i32, pub mbps: i32, pub fps: i32, pub cursor: i32, pub format: String, pub quality: i32 }

#[derive(Debug, Clone, PartialEq, Default)]
pub struct VbanConfig {
    pub status: i32,
    pub username: String,
    pub color: u32,
    pub streams_in: Vec<VbanStreamIn>,
    pub data_in: Vec<VbanDataIn>,
    pub command_in: Vec<VbanCommandIn>,
    pub streams_out: Vec<VbanStreamOut>,
    pub data_out: Vec<VbanDataOut>,
    pub frame_out: Vec<VbanFrameOut>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Settings {
    pub option_dev: OptionDev,
    pub talkback: (String, i32),
    pub monitor: (String, i32, i32),
    pub preset_folder: String,
    pub slots: Vec<SlotEntry>,
    pub midi_in: [String; 2],
    pub midi_out: String,
    pub grid: GridData,
    pub midi_map: MidiMap,
    pub vban: VbanConfig,
}

// ---------------------------------------------------------------- writing

fn delay(d: &OutDelay) -> (i32, f32) {
    (d.on, d.ms)
}

fn or_dash(s: &str) -> &str {
    if s.is_empty() { "-" } else { s }
}

pub fn write_grid_body(out: &mut String, g: &GridData) {
    for n in &g.names {
        match n {
            PointName::Input { slot, channel, name } => {
                let _ = writeln!(out, "\t<PointName slotin='{slot}' in='{channel}'>{name}</PointName>");
            }
            PointName::Output { slot, channel, name } => {
                let _ = writeln!(out, "\t<PointName slotout='{slot}' out='{channel}'>{name}</PointName>");
            }
        }
    }
    for p in &g.points {
        let _ = writeln!(
            out,
            "\t<Point slotin='{}' in='{}' slotout='{}' out='{}' dBGain='{:.2}' mute='{}' phase='{}' />",
            p.slot_in, p.input, p.slot_out, p.output, p.db, p.mute as i32, p.phase as i32
        );
    }
}

pub fn write_midi_map_body(out: &mut String, m: &MidiMap) {
    let _ = writeln!(out, "\t<MidiMapName>{}</MidiMapName>", m.name);
    for i in &m.items {
        let b = i.bytes;
        let _ = writeln!(
            out,
            "\t<MidiMapItem id='{}' b1='{:02X}' b2='{:02X}' b3='{:02X}' b4='{:02X}' b5='{:02X}' b6='{:02X}' coder='{}' ptt='{}' feed1='{}' feed2='{}' omni='{}' disabled='{}' feedOn='{}' feedOff='{}'/>",
            i.id, b[0], b[1], b[2], b[3], b[4], b[5], i.coder, i.ptt, i.feed1, i.feed2, i.omni, i.disabled, i.feed_on, i.feed_off
        );
    }
    for msg in &m.msgs {
        match msg {
            MidiMapMsg::FeedOn { id, msg } => {
                let _ = writeln!(out, "\t<MidiMapMsg id='{id}' feedOn='{msg}' />");
            }
            MidiMapMsg::FeedOff { id, msg } => {
                let _ = writeln!(out, "\t<MidiMapMsg id='{id}' feedOff='{msg}' />");
            }
        }
    }
}

pub fn write_vban_body(out: &mut String, v: &VbanConfig) {
    let _ = writeln!(out, "\t<VBAN status=\"{}\" username=\"{}\" color=\"{:08X}\" />", v.status, v.username, v.color);
    for s in &v.streams_in {
        let _ = writeln!(out, "\t<VBANStreamIn index='{}' status='{}' name='{}' ip='{}' port='{}' NQ='{}' />", s.index, s.status, s.name, s.ip, s.port, s.nq);
    }
    for s in &v.data_in {
        let _ = writeln!(out, "\t<VBANDataIn index='{}' status='{}' name='{}' ip='{}' port='{}' />", s.index, s.status, s.name, s.ip, s.port);
    }
    for s in &v.command_in {
        let _ = writeln!(out, "\t<VBANCommandIn index='{}' status='{}' name='{}' mouse='{}' ip='{}' port='{}' />", s.index, s.status, s.name, s.mouse, s.ip, s.port);
    }
    for s in &v.streams_out {
        let _ = writeln!(
            out,
            "\t<VBANStreamOut index='{}' status='{}' name='{}' ip='{}' port='{}' SR='{}' ch='{}' NQ='{}' format='{}' />",
            s.index, s.status, s.name, s.ip, s.port, s.sample_rate, s.channels, s.nq, s.format
        );
    }
    for s in &v.data_out {
        let _ = writeln!(out, "\t<VBANDataOut index='{}' source='{}' status='{}' name='{}' ip='{}' port='{}' />", s.index, s.source, s.status, s.name, s.ip, s.port);
    }
    for s in &v.frame_out {
        let _ = writeln!(
            out,
            "\t<VBANFrameOut index='{}' source='{}' status='{}' name='{}' ip='{}' port='{}' mbps='{}' fps='{}' cursor='{}' format='{}' quality='{}' />",
            s.index, s.source, s.status, s.name, s.ip, s.port, s.mbps, s.fps, s.cursor, s.format, s.quality
        );
    }
}

impl Settings {
    pub fn to_xml(&self) -> String {
        let mut o = String::with_capacity(96 * 1024);
        o.push_str(XML_HEADER);
        o.push_str("<VBAudioMatrixSettings>\n<VBAudioMatrixDeviceConfiguration>\n");
        let d = &self.option_dev;
        let _ = writeln!(o, "\t<OptionDev mme='{}' wdm='{}' ks='{}' asio='{}' />", d.mme, d.wdm, d.ks, d.asio);
        let _ = writeln!(o, "\t<OptionTalkback uniq='{}' channel='{}' />", self.talkback.0, self.talkback.1);
        let _ = writeln!(o, "\t<OptionMonitor uniq='{}' channel1='{}' channel2='{}' />", self.monitor.0, self.monitor.1, self.monitor.2);
        let _ = writeln!(o, "\t<OptionPreset>{}</OptionPreset>", self.preset_folder);
        for s in &self.slots {
            let _ = match s {
                SlotEntry::Clock { uniq, master, name, label } => {
                    writeln!(o, "\t<CLOCKSlot uniq='{uniq}' master='{master}' name=\"{name}\" >{label}</CLOCKSlot>")
                }
                SlotEntry::AsioDevice { uniq, master, color, guid, name, delay: dl, reset_resync, label } => {
                    let (on, ms) = delay(dl);
                    writeln!(o, "\t<AMDevice uniq='{uniq}' master='{master}' type='256' color='{color}' guid='{guid}' name=\"{name}\"  ODelayOn='{on}' ODelayMs='{ms:.2}' OResetResync='{reset_resync}' >{label}</AMDevice>")
                }
                SlotEntry::WinDevice { uniq, master, driver_type, color, name, delay: dl, label } => {
                    let (on, ms) = delay(dl);
                    writeln!(o, "\t<AMDevice uniq='{uniq}' master='{master}' type='{driver_type}' color='{color}' name=\"{name}\" ODelayOn='{on}' ODelayMs='{ms:.2}' >{label}</AMDevice>")
                }
                SlotEntry::Vban { uniq, color, online, name, delay: dl, label } => {
                    let (on, ms) = delay(dl);
                    writeln!(o, "\t<VBANSlot uniq='{uniq}' color='{color}' online='{online}' name=\"{name}\"  ODelayOn='{on}' ODelayMs='{ms:.2}' >{label}</VBANSlot>")
                }
                SlotEntry::VirtualAsio { uniq, color, online, latency, name, delay: dl, label } => {
                    let (on, ms) = delay(dl);
                    writeln!(o, "\t<VASIOSlot uniq='{uniq}' color='{color}' online='{online}' latency='{latency}' name=\"{name}\"  ODelayOn='{on}' ODelayMs='{ms:.2}' >{label}</VASIOSlot>")
                }
                SlotEntry::Vaio { uniq, color, online, name, delay: dl, label } => {
                    let (on, ms) = delay(dl);
                    writeln!(o, "\t<VAIOSlot uniq='{uniq}' color='{color}' online='{online}' name=\"{name}\"  ODelayOn='{on}' ODelayMs='{ms:.2}' >{label}</VAIOSlot>")
                }
            };
        }
        let _ = writeln!(o, "\t<MIDIDevIn index='1' name=\"{}\" />", or_dash(&self.midi_in[0]));
        let _ = writeln!(o, "\t<MIDIDevIn index='2' name=\"{}\" />", or_dash(&self.midi_in[1]));
        let _ = writeln!(o, "\t<MIDIDevOut index='1' name=\"{}\" />", or_dash(&self.midi_out));
        o.push_str("</VBAudioMatrixDeviceConfiguration>\n<VBAudioMatrixGridConfiguration>\n");
        write_grid_body(&mut o, &self.grid);
        o.push_str("</VBAudioMatrixGridConfiguration>\n<VBAudioMatrixMidiMap>\n");
        write_midi_map_body(&mut o, &self.midi_map);
        o.push_str("</VBAudioMatrixMidiMap>\n<VBANConfiguration>\n");
        write_vban_body(&mut o, &self.vban);
        o.push_str("</VBANConfiguration>\n</VBAudioMatrixSettings>\n");
        o
    }

    pub fn from_xml(doc: &str) -> Result<Self, crate::Error> {
        let dev = section(doc, "VBAudioMatrixDeviceConfiguration").ok_or(crate::Error::Missing("VBAudioMatrixDeviceConfiguration"))?;
        let one = |name: &'static str| elements(dev, name).into_iter().next().ok_or(crate::Error::Missing(name));
        let od = one("OptionDev")?;
        let tb = one("OptionTalkback")?;
        let mo = one("OptionMonitor")?;
        let pf = one("OptionPreset")?;
        let mut slots = Vec::new();
        for tag in ["CLOCKSlot", "AMDevice", "VAIOSlot", "VBANSlot", "VASIOSlot"] {
            for (pos, e) in tag_positions(dev, tag) {
                slots.push((pos, parse_slot(tag, &e)));
            }
        }
        slots.sort_by_key(|(p, _)| *p);
        let midi_in = elements(dev, "MIDIDevIn");
        let midi_name = |e: Option<&Element>| e.and_then(|e| e.attr("name")).filter(|n| *n != "-").unwrap_or("").to_string();
        Ok(Self {
            option_dev: OptionDev { mme: od.int("mme").unwrap_or(0), wdm: od.int("wdm").unwrap_or(0), ks: od.int("ks").unwrap_or(0), asio: od.int("asio").unwrap_or(0) },
            talkback: (tb.attr("uniq").unwrap_or("").into(), tb.int("channel").unwrap_or(0)),
            monitor: (mo.attr("uniq").unwrap_or("").into(), mo.int("channel1").unwrap_or(0), mo.int("channel2").unwrap_or(0)),
            preset_folder: pf.text.to_string(),
            slots: slots.into_iter().map(|(_, s)| s).collect(),
            midi_in: [midi_name(midi_in.iter().find(|e| e.int("index") == Some(1))), midi_name(midi_in.iter().find(|e| e.int("index") == Some(2)))],
            midi_out: midi_name(elements(dev, "MIDIDevOut").first()),
            grid: section(doc, "VBAudioMatrixGridConfiguration").map(parse_grid).unwrap_or_default(),
            midi_map: section(doc, "VBAudioMatrixMidiMap").map(parse_midi_map).unwrap_or_default(),
            vban: section(doc, "VBANConfiguration").map(parse_vban).unwrap_or_default(),
        })
    }
}

/// A standalone grid file (`VBAudioMatrixGridSettings`).
pub fn grid_file_to_xml(g: &GridData) -> String {
    let mut o = String::from(XML_HEADER);
    o.push_str("<VBAudioMatrixGridSettings>\n<VBAudioMatrixGridConfiguration>\n");
    write_grid_body(&mut o, g);
    o.push_str("</VBAudioMatrixGridConfiguration>\n</VBAudioMatrixGridSettings>\n");
    o
}

pub fn grid_file_from_xml(doc: &str) -> Result<GridData, crate::Error> {
    section(doc, "VBAudioMatrixGridConfiguration").map(parse_grid).ok_or(crate::Error::Missing("VBAudioMatrixGridConfiguration"))
}

// ---------------------------------------------------------------- reading

fn tag_positions<'a>(doc: &'a str, tag: &str) -> Vec<(usize, Element<'a>)> {
    let open = format!("<{tag} ");
    let positions: Vec<usize> = doc.match_indices(&open).map(|(i, _)| i).collect();
    positions.into_iter().zip(elements(doc, tag)).collect()
}

fn s(e: &Element, k: &str) -> String {
    e.attr(k).unwrap_or("").to_string()
}

fn parse_slot(tag: &str, e: &Element) -> SlotEntry {
    let i = |k| e.int(k).unwrap_or(0);
    let delay = OutDelay { on: i("ODelayOn"), ms: e.float("ODelayMs").unwrap_or(0.0) };
    let label = e.text.to_string();
    match tag {
        "CLOCKSlot" => SlotEntry::Clock { uniq: s(e, "uniq"), master: i("master"), name: s(e, "name"), label },
        "AMDevice" if i("type") == 256 => SlotEntry::AsioDevice {
            uniq: s(e, "uniq"), master: i("master"), color: i("color"), guid: s(e, "guid"), name: s(e, "name"), delay, reset_resync: i("OResetResync"), label,
        },
        "AMDevice" => SlotEntry::WinDevice { uniq: s(e, "uniq"), master: i("master"), driver_type: i("type"), color: i("color"), name: s(e, "name"), delay, label },
        "VBANSlot" => SlotEntry::Vban { uniq: s(e, "uniq"), color: i("color"), online: i("online"), name: s(e, "name"), delay, label },
        "VASIOSlot" => SlotEntry::VirtualAsio { uniq: s(e, "uniq"), color: i("color"), online: i("online"), latency: i("latency"), name: s(e, "name"), delay, label },
        _ => SlotEntry::Vaio { uniq: s(e, "uniq"), color: i("color"), online: i("online"), name: s(e, "name"), delay, label },
    }
}

pub fn parse_grid(sec: &str) -> GridData {
    let names = elements(sec, "PointName")
        .iter()
        .filter_map(|e| {
            if let Some(slot) = e.attr("slotin") {
                Some(PointName::Input { slot: slot.into(), channel: e.int("in")?, name: e.text.into() })
            } else {
                Some(PointName::Output { slot: e.attr("slotout")?.into(), channel: e.int("out")?, name: e.text.into() })
            }
        })
        .collect();
    let points = elements(sec, "Point")
        .iter()
        .filter_map(|e| {
            Some(GridPoint {
                slot_in: e.attr("slotin")?.into(),
                input: e.int("in")?,
                slot_out: e.attr("slotout")?.into(),
                output: e.int("out")?,
                db: e.float("dBGain").unwrap_or(0.0),
                mute: e.int("mute").unwrap_or(0) != 0,
                phase: e.int("phase").unwrap_or(0) != 0,
            })
        })
        .collect();
    GridData { names, points }
}

pub fn parse_midi_map(sec: &str) -> MidiMap {
    let name = elements(sec, "MidiMapName").first().map(|e| e.text.to_string()).unwrap_or_default();
    let items = elements(sec, "MidiMapItem")
        .iter()
        .map(|e| {
            let mut bytes = [0u8; 6];
            for (k, b) in bytes.iter_mut().enumerate() {
                *b = e.hex(&format!("b{}", k + 1)).unwrap_or(0) as u8;
            }
            let i = |k| e.int(k).unwrap_or(0);
            MidiMapItem {
                id: s(e, "id"), bytes, coder: i("coder"), ptt: i("ptt"), feed1: i("feed1"), feed2: i("feed2"), omni: i("omni"),
                disabled: i("disabled"), feed_on: e.int("feedOn").unwrap_or(127), feed_off: i("feedOff"),
            }
        })
        .collect();
    let msgs = elements(sec, "MidiMapMsg")
        .iter()
        .filter_map(|e| match (e.attr("feedOn"), e.attr("feedOff")) {
            (Some(m), _) => Some(MidiMapMsg::FeedOn { id: s(e, "id"), msg: m.into() }),
            (_, Some(m)) => Some(MidiMapMsg::FeedOff { id: s(e, "id"), msg: m.into() }),
            _ => None,
        })
        .collect();
    MidiMap { name, items, msgs }
}

pub fn parse_vban(sec: &str) -> VbanConfig {
    let head = elements(sec, "VBAN");
    let h = head.first();
    let i = |e: &Element, k| e.int(k).unwrap_or(0);
    VbanConfig {
        status: h.map(|e| i(e, "status")).unwrap_or(0),
        username: h.map(|e| s(e, "username")).unwrap_or_default(),
        color: h.and_then(|e| e.hex("color")).unwrap_or(0),
        streams_in: elements(sec, "VBANStreamIn").iter().map(|e| VbanStreamIn { index: i(e, "index"), status: i(e, "status"), name: s(e, "name"), ip: s(e, "ip"), port: i(e, "port"), nq: i(e, "NQ") }).collect(),
        data_in: elements(sec, "VBANDataIn").iter().map(|e| VbanDataIn { index: i(e, "index"), status: i(e, "status"), name: s(e, "name"), ip: s(e, "ip"), port: i(e, "port") }).collect(),
        command_in: elements(sec, "VBANCommandIn").iter().map(|e| VbanCommandIn { index: i(e, "index"), status: i(e, "status"), name: s(e, "name"), mouse: i(e, "mouse"), ip: s(e, "ip"), port: i(e, "port") }).collect(),
        streams_out: elements(sec, "VBANStreamOut")
            .iter()
            .map(|e| VbanStreamOut { index: i(e, "index"), status: i(e, "status"), name: s(e, "name"), ip: s(e, "ip"), port: i(e, "port"), sample_rate: i(e, "SR"), channels: i(e, "ch"), nq: i(e, "NQ"), format: i(e, "format") })
            .collect(),
        data_out: elements(sec, "VBANDataOut").iter().map(|e| VbanDataOut { index: i(e, "index"), source: i(e, "source"), status: i(e, "status"), name: s(e, "name"), ip: s(e, "ip"), port: i(e, "port") }).collect(),
        frame_out: elements(sec, "VBANFrameOut")
            .iter()
            .map(|e| VbanFrameOut {
                index: i(e, "index"), source: i(e, "source"), status: i(e, "status"), name: s(e, "name"), ip: s(e, "ip"), port: i(e, "port"),
                mbps: i(e, "mbps"), fps: i(e, "fps"), cursor: i(e, "cursor"), format: s(e, "format"), quality: i(e, "quality"),
            })
            .collect(),
    }
}

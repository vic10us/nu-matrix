//! Preset patch files (`PresetPatch_%02i.xml`).

use std::fmt::Write as _;

use crate::scan::{elements, section};
use crate::settings::XML_HEADER;

/// A rectangular zone of the grid, inclusive corners (1-based channels).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Zone {
    pub slot_in0: String,
    pub in0: i32,
    pub slot_out0: String,
    pub out0: i32,
    pub slot_in1: String,
    pub in1: i32,
    pub slot_out1: String,
    pub out1: i32,
}

#[derive(Debug, Clone, PartialEq)]
pub struct PresetPoint {
    pub slot_in: String,
    pub input: i32,
    pub slot_out: String,
    pub output: i32,
    pub db: f32,
    pub mute: bool,
    pub phase: bool,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct PresetPatch {
    pub name: String,
    pub comment: String,
    pub zones: Vec<Zone>,
    pub points: Vec<PresetPoint>,
}

/// Maximum zones per preset (fixed array in VB-Audio Matrix's preset record).
pub const MAX_ZONES: usize = 64;
/// Number of preset patches.
pub const PRESET_COUNT: usize = 64;

/// File name of preset `n` (1-based) inside the preset folder.
pub fn file_name(n: usize) -> String {
    format!("PresetPatch_{n:02}.xml")
}

impl PresetPatch {
    pub fn to_xml(&self) -> String {
        let mut o = String::from(XML_HEADER);
        o.push_str("<VBAudioMatrixPresetPatch>\n");
        let _ = writeln!(o, "\t<PresetName nbzone='{}' nbpoint='{}' >{}</PresetName>", self.zones.len(), self.points.len(), self.name);
        let _ = writeln!(o, "\t<PresetComment>{}</PresetComment>", self.comment);
        for (k, z) in self.zones.iter().enumerate() {
            let _ = writeln!(
                o,
                "\t<PresetZone index='{k}' slotin0='{}' in0='{}' slotout0='{}' out0='{}' slotin1='{}' in1='{}' slotout1='{}' out1='{}'/>",
                z.slot_in0, z.in0, z.slot_out0, z.out0, z.slot_in1, z.in1, z.slot_out1, z.out1
            );
        }
        for (k, p) in self.points.iter().enumerate() {
            let _ = writeln!(
                o,
                "\t<PresetPoint index='{k}' slotin='{}' in='{}' slotout='{}' out='{}' dBGain='{:.2}' mute='{}' phase='{}' />",
                p.slot_in, p.input, p.slot_out, p.output, p.db, p.mute as i32, p.phase as i32
            );
        }
        o.push_str("</VBAudioMatrixPresetPatch>\n");
        o
    }

    pub fn from_xml(doc: &str) -> Result<Self, crate::Error> {
        let body = section(doc, "VBAudioMatrixPresetPatch").ok_or(crate::Error::Missing("VBAudioMatrixPresetPatch"))?;
        let s = |e: &crate::scan::Element, k: &str| e.attr(k).unwrap_or("").to_string();
        let i = |e: &crate::scan::Element, k: &str| e.int(k).unwrap_or(0);
        Ok(Self {
            name: elements(body, "PresetName").first().map(|e| e.text.to_string()).unwrap_or_default(),
            comment: elements(body, "PresetComment").first().map(|e| e.text.to_string()).unwrap_or_default(),
            zones: elements(body, "PresetZone")
                .iter()
                .take(MAX_ZONES)
                .map(|e| Zone {
                    slot_in0: s(e, "slotin0"), in0: i(e, "in0"), slot_out0: s(e, "slotout0"), out0: i(e, "out0"),
                    slot_in1: s(e, "slotin1"), in1: i(e, "in1"), slot_out1: s(e, "slotout1"), out1: i(e, "out1"),
                })
                .collect(),
            points: elements(body, "PresetPoint")
                .iter()
                .map(|e| PresetPoint {
                    slot_in: s(e, "slotin"), input: i(e, "in"), slot_out: s(e, "slotout"), output: i(e, "out"),
                    db: e.float("dBGain").unwrap_or(0.0), mute: i(e, "mute") != 0, phase: i(e, "phase") != 0,
                })
                .collect(),
        })
    }
}

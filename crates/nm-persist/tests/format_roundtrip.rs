//! Format round-trip: settings and preset files written by VB-Audio Matrix re-serialize byte-for-byte.
//! Samples live in `tests/fixtures/`: files written by VB-Audio Matrix, anonymised (device name,
//! driver GUID and VBAN colour replaced; every other byte as written).

use std::path::PathBuf;

use nm_persist::{PresetPatch, Settings, settings};

fn sample(name: &str) -> Option<String> {
    let p = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures").join(name);
    std::fs::read_to_string(p).ok()
}

#[test]
fn settings_files_roundtrip_byte_exact() {
    for f in ["VBAudioMatrixCoconut_LastSettings.xml", "VBAudioMatrixCoconut_TodaySettings.xml", "VBAudioMatrixCoconut_YesterdaySettings.xml", "VBAudioMatrixCoconut_Default.xml"] {
        let Some(doc) = sample(f) else { eprintln!("skip {f}: sample not present"); continue };
        let s = Settings::from_xml(&doc).unwrap();
        assert_eq!(s.grid.points.len(), 166, "{f}");
        assert_eq!(s.midi_map.items.len(), 327, "{f}");
        let out = s.to_xml();
        if out != doc {
            let line = out.lines().zip(doc.lines()).position(|(a, b)| a != b).unwrap_or(0);
            panic!("{f} differs at line {}:\n ours: {:?}\n orig: {:?}", line + 1, out.lines().nth(line), doc.lines().nth(line));
        }
    }
}

#[test]
fn grid_file_roundtrip_byte_exact() {
    let Some(doc) = sample("Routing1.xml") else { return };
    let g = settings::grid_file_from_xml(&doc).unwrap();
    assert_eq!(settings::grid_file_to_xml(&g), doc);
}

#[test]
fn preset_roundtrip() {
    let p = PresetPatch {
        name: "Live".into(),
        comment: "two zones".into(),
        zones: vec![nm_persist::Zone { slot_in0: "ASIO128".into(), in0: 1, slot_out0: "VASIO8".into(), out0: 1, slot_in1: "ASIO128".into(), in1: 2, slot_out1: "VASIO8".into(), out1: 2 }],
        points: vec![nm_persist::PresetPoint { slot_in: "ASIO128".into(), input: 1, slot_out: "VASIO8".into(), output: 1, db: -3.5, mute: false, phase: true }],
    };
    let xml = p.to_xml();
    assert!(xml.contains("\t<PresetName nbzone='1' nbpoint='1' >Live</PresetName>\n"));
    assert!(xml.contains("dBGain='-3.50' mute='0' phase='1' />"));
    assert_eq!(PresetPatch::from_xml(&xml).unwrap(), p);
}

#[test]
fn original_preset_files_roundtrip_byte_exact() {
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/presets");
    let Ok(entries) = std::fs::read_dir(&dir) else { return };
    let mut n = 0;
    for e in entries.flatten() {
        let doc = std::fs::read_to_string(e.path()).unwrap();
        let p = PresetPatch::from_xml(&doc).unwrap();
        assert_eq!(p.to_xml(), doc, "{}", e.path().display());
        n += 1;
    }
    assert!(n > 0);
}

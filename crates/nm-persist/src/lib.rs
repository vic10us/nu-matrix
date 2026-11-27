//! Byte-compatible reading and writing of VB-Audio Matrix's files.

pub mod preset;
pub mod scan;
pub mod settings;

pub use preset::{PresetPatch, PresetPoint, Zone};
pub use settings::{GridData, GridPoint, MidiMap, OptionDev, OutDelay, PointName, Settings, SlotEntry, VbanConfig};

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("missing element <{0}>")]
    Missing(&'static str),
    #[error(transparent)]
    Io(#[from] std::io::Error),
}

/// File names used by VB-Audio Matrix.
pub mod files {
    pub const DEFAULT: &str = "VBAudioMatrixCoconut_Default.xml";
    pub const LAST: &str = "VBAudioMatrixCoconut_LastSettings.xml";
    pub const TODAY: &str = "VBAudioMatrixCoconut_TodaySettings.xml";
    pub const YESTERDAY: &str = "VBAudioMatrixCoconut_YesterdaySettings.xml";
    pub const DOCUMENTS_FOLDER: &str = "VBAudioMatrix";
    pub const DEFAULT_PRESET_FOLDER: &str = "PresetPatch";
}

//! Core routing model and DSP for nu-matrix.

pub mod activity;
pub mod fifo;
pub mod grid;
pub mod mixer;
pub mod preset;
pub mod slots;
pub mod triple;

pub use activity::{Activity, SlotState};
pub use grid::{Address, Grid, Point};
pub use slots::{SLOTS, SlotDescriptor, SlotKind, Topology};

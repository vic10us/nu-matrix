//! Physical audio device back-ends.
//!
//! Every stream calls one [`Callback`] per block with planar f32 buffers: `input[ch * frames + t]`
//! (captured) and `output[ch * frames + t]` (to play, pre-zeroed). The engine runtime decides whether
//! a stream is the clock master (its callback runs the engine cycle) or is coupled through a FIFO.

pub mod convert;
#[cfg(windows)]
pub mod asio;
#[cfg(windows)]
pub mod wasapi;
#[cfg(windows)]
pub mod mme;
#[cfg(windows)]
pub mod vaio;
#[cfg(windows)]
pub mod process;

pub use convert::Format;

/// Block callback: `(input, output, frames)`.
pub type Callback = Box<dyn FnMut(&[f32], &mut [f32], usize) + Send + 'static>;

/// What a stream actually opened with.
#[derive(Debug, Clone, PartialEq)]
pub struct StreamInfo {
    pub name: String,
    pub sample_rate: u32,
    /// Frames per callback.
    pub frames: usize,
    /// Channels delivered to / taken from the callback (≤ the requested maximum).
    pub inputs: usize,
    pub outputs: usize,
    /// Channels the device itself has.
    pub device_inputs: usize,
    pub device_outputs: usize,
    pub input_latency: usize,
    pub output_latency: usize,
    pub format: Format,
    pub exclusive: bool,
    /// Channel names reported by the driver (ASIO `getChannelInfo`); empty when unknown.
    pub input_names: Vec<String>,
    pub output_names: Vec<String>,
}

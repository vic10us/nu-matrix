//! Minimal Steinberg ASIO ABI (COM `IASIO` vtable, structures, constants) written from the public
//! interface description, plus a host-side wrapper for loading a driver DLL directly.
//! Used by the virtual ASIO driver, the ASIO host back-end and the protocol probe.

#![allow(non_snake_case)]

use std::ffi::c_void;

pub type AsioBool = i32;
pub type AsioError = i32;

pub const ASE_OK: AsioError = 0;
pub const ASE_SUCCESS: AsioError = 0x3f48_47a0;
pub const ASE_NOT_PRESENT: AsioError = -1000;
pub const ASE_HW_MALFUNCTION: AsioError = -999;
pub const ASE_INVALID_PARAMETER: AsioError = -998;
pub const ASE_INVALID_MODE: AsioError = -997;
pub const ASE_SP_NOT_ADVANCING: AsioError = -996;
pub const ASE_NO_CLOCK: AsioError = -995;
pub const ASE_NO_MEMORY: AsioError = -994;

/// Whether a driver call succeeded (some drivers return `ASE_SUCCESS` where `ASE_OK` is expected).
pub fn succeeded(e: AsioError) -> bool {
    e == ASE_OK || e == ASE_SUCCESS
}

/// SDK name of an error code, for messages.
pub fn error_name(e: AsioError) -> String {
    match e {
        ASE_OK => "ASE_OK".into(),
        ASE_SUCCESS => "ASE_SUCCESS".into(),
        ASE_NOT_PRESENT => "ASE_NotPresent".into(),
        ASE_HW_MALFUNCTION => "ASE_HWMalfunction".into(),
        ASE_INVALID_PARAMETER => "ASE_InvalidParameter".into(),
        ASE_INVALID_MODE => "ASE_InvalidMode".into(),
        ASE_SP_NOT_ADVANCING => "ASE_SPNotAdvancing".into(),
        ASE_NO_CLOCK => "ASE_NoClock".into(),
        ASE_NO_MEMORY => "ASE_NoMemory".into(),
        _ => format!("error {e}"),
    }
}

pub const ASIO_ST_INT32_LSB: i32 = 18;
pub const ASIO_ST_FLOAT32_LSB: i32 = 19;

/// `asioMessage` selectors.
pub mod msg {
    pub const SELECTOR_SUPPORTED: i32 = 1;
    pub const ENGINE_VERSION: i32 = 2;
    pub const RESET_REQUEST: i32 = 3;
    pub const BUFFER_SIZE_CHANGE: i32 = 4;
    pub const RESYNC_REQUEST: i32 = 5;
    pub const LATENCIES_CHANGED: i32 = 6;
    pub const SUPPORTS_TIME_INFO: i32 = 7;
    pub const SUPPORTS_TIME_CODE: i32 = 8;
}

/// `future` selectors.
pub mod future {
    pub const ENABLE_TIME_CODE_READ: i32 = 1;
    pub const DISABLE_TIME_CODE_READ: i32 = 2;
    pub const CAN_TIME_INFO: i32 = 10;
    pub const CAN_TIME_CODE: i32 = 11;
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct AsioSamples {
    pub hi: u32,
    pub lo: u32,
}

impl AsioSamples {
    pub fn from_u64(v: u64) -> Self {
        Self { hi: (v >> 32) as u32, lo: v as u32 }
    }
    pub fn to_u64(self) -> u64 {
        (self.hi as u64) << 32 | self.lo as u64
    }
}

pub type AsioTimeStamp = AsioSamples;

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct AsioClockSource {
    pub index: i32,
    pub associated_channel: i32,
    pub associated_group: i32,
    pub is_current_source: AsioBool,
    pub name: [u8; 32],
}

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct AsioChannelInfo {
    pub channel: i32,
    pub is_input: AsioBool,
    pub is_active: AsioBool,
    pub channel_group: i32,
    pub sample_type: i32,
    pub name: [u8; 32],
}

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct AsioBufferInfo {
    pub is_input: AsioBool,
    pub channel_num: i32,
    pub buffers: [*mut c_void; 2],
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct AsioTimeInfo {
    pub speed: f64,
    pub system_time: AsioTimeStamp,
    pub sample_position: AsioSamples,
    pub sample_rate: f64,
    pub flags: u32,
    pub reserved: [u8; 12],
}

pub mod time_flags {
    pub const SYSTEM_TIME_VALID: u32 = 1;
    pub const SAMPLE_POSITION_VALID: u32 = 1 << 1;
    pub const SAMPLE_RATE_VALID: u32 = 1 << 2;
    pub const SPEED_VALID: u32 = 1 << 3;
    pub const SAMPLE_RATE_CHANGED: u32 = 1 << 4;
    pub const CLOCK_SOURCE_CHANGED: u32 = 1 << 5;
}

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct AsioTimeCode {
    pub speed: f64,
    pub time_code_samples: AsioSamples,
    pub flags: u32,
    pub future: [u8; 64],
}

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct AsioTime {
    pub reserved: [i32; 4],
    pub time_info: AsioTimeInfo,
    pub time_code: AsioTimeCode,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct AsioCallbacks {
    pub buffer_switch: Option<unsafe extern "C" fn(index: i32, direct_process: AsioBool)>,
    pub sample_rate_did_change: Option<unsafe extern "C" fn(sr: f64)>,
    pub asio_message: Option<unsafe extern "C" fn(selector: i32, value: i32, message: *mut c_void, opt: *mut f64) -> i32>,
    pub buffer_switch_time_info: Option<unsafe extern "C" fn(params: *mut AsioTime, index: i32, direct_process: AsioBool) -> *mut AsioTime>,
}

/// GUID in the COM binary layout.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Guid {
    pub data1: u32,
    pub data2: u16,
    pub data3: u16,
    pub data4: [u8; 8],
}

impl Guid {
    /// Parses `XXXXXXXX-XXXX-XXXX-XXXX-XXXXXXXXXXXX` (braces optional).
    pub fn parse(s: &str) -> Option<Self> {
        let h: String = s.chars().filter(|c| c.is_ascii_hexdigit()).collect();
        if h.len() != 32 {
            return None;
        }
        let b = |r: std::ops::Range<usize>| u64::from_str_radix(&h[r], 16).ok();
        let mut data4 = [0u8; 8];
        for (k, d) in data4.iter_mut().enumerate() {
            *d = b(16 + 2 * k..18 + 2 * k)? as u8;
        }
        Some(Self { data1: b(0..8)? as u32, data2: b(8..12)? as u16, data3: b(12..16)? as u16, data4 })
    }
    pub fn to_braced(&self) -> String {
        let d = self.data4;
        format!(
            "{{{:08X}-{:04X}-{:04X}-{:02X}{:02X}-{:02X}{:02X}{:02X}{:02X}{:02X}{:02X}}}",
            self.data1, self.data2, self.data3, d[0], d[1], d[2], d[3], d[4], d[5], d[6], d[7]
        )
    }
}

pub const IID_IUNKNOWN: Guid = Guid { data1: 0, data2: 0, data3: 0, data4: [0xC0, 0, 0, 0, 0, 0, 0, 0x46] };
pub const IID_ICLASSFACTORY: Guid = Guid { data1: 1, data2: 0, data3: 0, data4: [0xC0, 0, 0, 0, 0, 0, 0, 0x46] };

pub type This = *mut c_void;

/// Declares the `IASIO` vtable. IUnknown methods are COM (`system`); the driver methods are C++
/// virtual functions without a declared convention, so `thiscall` on 32-bit x86 and the platform
/// convention elsewhere.
macro_rules! iasio_vtbl {
    ($abi:literal) => {
        /// The `IASIO` vtable (IUnknown first).
        #[repr(C)]
        pub struct IasioVtbl {
            pub query_interface: unsafe extern "system" fn(This, *const Guid, *mut *mut c_void) -> i32,
            pub add_ref: unsafe extern "system" fn(This) -> u32,
            pub release: unsafe extern "system" fn(This) -> u32,
            pub init: unsafe extern $abi fn(This, *mut c_void) -> AsioBool,
            pub get_driver_name: unsafe extern $abi fn(This, *mut u8),
            pub get_driver_version: unsafe extern $abi fn(This) -> i32,
            pub get_error_message: unsafe extern $abi fn(This, *mut u8),
            pub start: unsafe extern $abi fn(This) -> AsioError,
            pub stop: unsafe extern $abi fn(This) -> AsioError,
            pub get_channels: unsafe extern $abi fn(This, *mut i32, *mut i32) -> AsioError,
            pub get_latencies: unsafe extern $abi fn(This, *mut i32, *mut i32) -> AsioError,
            pub get_buffer_size: unsafe extern $abi fn(This, *mut i32, *mut i32, *mut i32, *mut i32) -> AsioError,
            pub can_sample_rate: unsafe extern $abi fn(This, f64) -> AsioError,
            pub get_sample_rate: unsafe extern $abi fn(This, *mut f64) -> AsioError,
            pub set_sample_rate: unsafe extern $abi fn(This, f64) -> AsioError,
            pub get_clock_sources: unsafe extern $abi fn(This, *mut AsioClockSource, *mut i32) -> AsioError,
            pub set_clock_source: unsafe extern $abi fn(This, i32) -> AsioError,
            pub get_sample_position: unsafe extern $abi fn(This, *mut AsioSamples, *mut AsioTimeStamp) -> AsioError,
            pub get_channel_info: unsafe extern $abi fn(This, *mut AsioChannelInfo) -> AsioError,
            pub create_buffers: unsafe extern $abi fn(This, *mut AsioBufferInfo, i32, i32, *const AsioCallbacks) -> AsioError,
            pub dispose_buffers: unsafe extern $abi fn(This) -> AsioError,
            pub control_panel: unsafe extern $abi fn(This) -> AsioError,
            pub future: unsafe extern $abi fn(This, i32, *mut c_void) -> AsioError,
            pub output_ready: unsafe extern $abi fn(This) -> AsioError,
        }
    };
}

#[cfg(target_arch = "x86")]
iasio_vtbl!("thiscall");
#[cfg(not(target_arch = "x86"))]
iasio_vtbl!("system");

/// Defines an `IASIO` method with the calling convention of [`IasioVtbl`].
#[macro_export]
macro_rules! asio_method {
    ($(#[$m:meta])* unsafe fn $name:ident($($arg:ident: $ty:ty),* $(,)?) $(-> $ret:ty)? $body:block) => {
        #[cfg(target_arch = "x86")]
        $(#[$m])* unsafe extern "thiscall" fn $name($($arg: $ty),*) $(-> $ret)? $body
        #[cfg(not(target_arch = "x86"))]
        $(#[$m])* unsafe extern "system" fn $name($($arg: $ty),*) $(-> $ret)? $body
    };
}

#[repr(C)]
pub struct IClassFactoryVtbl {
    pub query_interface: unsafe extern "system" fn(This, *const Guid, *mut *mut c_void) -> i32,
    pub add_ref: unsafe extern "system" fn(This) -> u32,
    pub release: unsafe extern "system" fn(This) -> u32,
    pub create_instance: unsafe extern "system" fn(This, *mut c_void, *const Guid, *mut *mut c_void) -> i32,
    pub lock_server: unsafe extern "system" fn(This, i32) -> i32,
}

/// C string from a fixed buffer.
pub fn cstr(buf: &[u8]) -> String {
    let end = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
    String::from_utf8_lossy(&buf[..end]).into_owned()
}

#[cfg(windows)]
pub mod host;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[cfg(target_pointer_width = "64")]
    fn struct_sizes_match_asio_sdk_x64() {
        assert_eq!(std::mem::size_of::<AsioClockSource>(), 48);
        assert_eq!(std::mem::size_of::<AsioChannelInfo>(), 52);
        assert_eq!(std::mem::size_of::<AsioBufferInfo>(), 24);
        assert_eq!(std::mem::size_of::<AsioCallbacks>(), 32);
        assert_eq!(std::mem::size_of::<AsioTimeInfo>(), 48);
    }

    #[test]
    fn guid_roundtrip() {
        let g = Guid::parse("{33E151FF-AA05-4f03-8285-9444FB933638}").unwrap();
        assert_eq!(g.to_braced(), "{33E151FF-AA05-4F03-8285-9444FB933638}");
    }
}

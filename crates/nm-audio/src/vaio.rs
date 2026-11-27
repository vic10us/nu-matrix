//! Matrix VAIO client: talks to the installed VB-Matrix VAIO kernel
//! driver exactly as VB-Audio Matrix does and exchanges audio through the driver's shared rings.
//!
//! VB-Audio Matrix opens the device with `FILE_SHARE_READ` only, so while it runs a second client
//! cannot open the driver for writing: [`Driver::open`] then fails with a sharing violation.

use std::sync::atomic::{Ordering, compiler_fence};

use windows_sys::Win32::Devices::DeviceAndDriverInstallation::*;
use windows_sys::Win32::Foundation::{CloseHandle, GetLastError, HANDLE, INVALID_HANDLE_VALUE};
use windows_sys::Win32::Storage::FileSystem::{CreateFileW, FILE_SHARE_READ, OPEN_EXISTING};
use windows_sys::Win32::System::IO::DeviceIoControl;
use windows_sys::core::GUID;

/// Device interface of the VAIO driver.
pub const INTERFACE: GUID = GUID::from_u128(0x66caa746_1518_4c53_b6e6_9e550a734fd1);

pub mod ioctl {
    /// Start (1) / stop (0) the driver's streaming; returns the previous state.
    pub const START: u32 = 0x222010;
    /// Driver version (u32; byte 2 ≥ 4 = shared synchronization buffers available).
    pub const VERSION: u32 = 0x222040;
    /// Set the engine sample rate.
    pub const SAMPLE_RATE: u32 = 0x222048;
    /// Device info (0x1a0 bytes) for a VAIO index.
    pub const INFO: u32 = 0x222050;
    /// Map (1) / unmap (0) a VAIO's rings: out = [input ring ptr, output ring ptr, …] (0x20 bytes).
    pub const MAP: u32 = 0x222054;
    /// Per-VAIO buffer size request.
    pub const BUFFER: u32 = 0x22205c;
}

/// Sample scale of the rings (int32 = f × 2^18).
pub const SCALE: f32 = 262144.0;

pub struct Driver {
    h: HANDLE,
    pub version: u32,
}

unsafe impl Send for Driver {}
unsafe impl Sync for Driver {}

impl Driver {
    pub fn open() -> Result<Self, String> {
        unsafe {
            let set = SetupDiGetClassDevsW(&INTERFACE, std::ptr::null(), std::ptr::null_mut(), DIGCF_PRESENT | DIGCF_DEVICEINTERFACE);
            if set == INVALID_HANDLE_VALUE as isize as _ {
                return Err("Matrix VAIO not installed".into());
            }
            let mut data: SP_DEVICE_INTERFACE_DATA = std::mem::zeroed();
            data.cbSize = std::mem::size_of::<SP_DEVICE_INTERFACE_DATA>() as u32;
            if SetupDiEnumDeviceInterfaces(set, std::ptr::null(), &INTERFACE, 0, &mut data) == 0 {
                SetupDiDestroyDeviceInfoList(set);
                return Err("Matrix VAIO not installed".into());
            }
            let mut need = 0u32;
            SetupDiGetDeviceInterfaceDetailW(set, &data, std::ptr::null_mut(), 0, &mut need, std::ptr::null_mut());
            let mut buf = vec![0u64; (need as usize).div_ceil(8) + 1];
            let detail = buf.as_mut_ptr() as *mut SP_DEVICE_INTERFACE_DETAIL_DATA_W;
            (*detail).cbSize = std::mem::size_of::<SP_DEVICE_INTERFACE_DETAIL_DATA_W>() as u32;
            let ok = SetupDiGetDeviceInterfaceDetailW(set, &data, detail, need, std::ptr::null_mut(), std::ptr::null_mut());
            SetupDiDestroyDeviceInfoList(set);
            if ok == 0 {
                return Err("Matrix VAIO interface not readable".into());
            }
            let path = std::ptr::addr_of!((*detail).DevicePath) as *const u16;
            let h = CreateFileW(path, 0xC000_0000, FILE_SHARE_READ, std::ptr::null(), OPEN_EXISTING, 0x800, std::ptr::null_mut());
            if h == INVALID_HANDLE_VALUE {
                let e = GetLastError();
                return Err(if e == 32 { "Matrix VAIO is in use by another application (VB-Audio Matrix?)".into() } else { format!("Matrix VAIO open error {e}") });
            }
            let mut d = Self { h, version: 0 };
            let mut v = [0u8; 4];
            d.ioctl(ioctl::VERSION, &[], &mut v);
            d.version = u32::from_le_bytes(v);
            Ok(d)
        }
    }

    fn ioctl(&self, code: u32, input: &[u8], out: &mut [u8]) -> bool {
        let mut n = 0u32;
        unsafe {
            DeviceIoControl(
                self.h,
                code,
                if input.is_empty() { std::ptr::null() } else { input.as_ptr().cast() },
                input.len() as u32,
                if out.is_empty() { std::ptr::null_mut() } else { out.as_mut_ptr().cast() },
                out.len() as u32,
                &mut n,
                std::ptr::null_mut(),
            ) != 0
        }
    }

    /// VB-Audio Matrix's 16-byte request: two u32 then zeros.
    fn req(a: u32, b: u32) -> [u8; 16] {
        let mut r = [0u8; 16];
        r[..4].copy_from_slice(&a.to_le_bytes());
        r[4..8].copy_from_slice(&b.to_le_bytes());
        r
    }

    pub fn info(&self, index: u32) -> Vec<u8> {
        let mut out = vec![0u8; 0x1a0];
        self.ioctl(ioctl::INFO, &Self::req(index, 0), &mut out);
        out
    }

    /// Maps a VAIO's rings: (input ring, output ring).
    pub fn map(&self, index: u32) -> Option<(Ring, Ring)> {
        let mut out = [0u8; 0x20];
        self.ioctl(ioctl::MAP, &Self::req(index, 1), &mut out);
        let a = u64::from_le_bytes(out[..8].try_into().unwrap()) as *mut i32;
        let b = u64::from_le_bytes(out[8..16].try_into().unwrap()) as *mut i32;
        (!a.is_null() && !b.is_null()).then(|| (Ring(a), Ring(b)))
    }

    pub fn unmap(&self, index: u32) {
        let mut out = [0u8; 0x20];
        self.ioctl(ioctl::MAP, &Self::req(index, 0), &mut out);
    }

    pub fn set_sample_rate(&self, sr: u32) {
        let mut out = [0u8; 4];
        self.ioctl(ioctl::SAMPLE_RATE, &sr.to_le_bytes(), &mut out);
    }

    pub fn start(&self, on: bool) {
        let mut out = [0xffu8; 4];
        self.ioctl(ioctl::START, &(on as u32).to_le_bytes(), &mut out);
    }
}

impl Drop for Driver {
    fn drop(&mut self) {
        unsafe { CloseHandle(self.h) };
    }
}

/// A ring header shared with the driver: `[0]` requested size, `[1]` driver SR, `[2]` data offset
/// (bytes), `[3]` max size, `[4]` channels, `[5]` ring size, `[6]` write pos, `[7]` read pos,
/// `[8]` current SR, `[0x39]` error count, `[0x3a]` refill flag; data = interleaved int32.
#[derive(Clone, Copy)]
pub struct Ring(*mut i32);

unsafe impl Send for Ring {}

impl Ring {
    fn get(&self, k: usize) -> i32 {
        compiler_fence(Ordering::SeqCst);
        unsafe { self.0.add(k).read_volatile() }
    }
    fn set(&self, k: usize, v: i32) {
        unsafe { self.0.add(k).write_volatile(v) };
        compiler_fence(Ordering::SeqCst);
    }
    fn data(&self) -> *mut i32 {
        unsafe { (self.0 as *mut u8).add(self.get(2) as usize) as *mut i32 }
    }
    pub fn channels(&self) -> usize {
        self.get(4).max(0) as usize
    }
    pub fn sample_rate(&self) -> u32 {
        self.get(1).max(0) as u32
    }

    /// Common header update of both directions (size request clamp, SR latch).
    fn sync(&self) {
        let mut req = self.get(0);
        let size = self.get(5);
        if req != size {
            if size < req {
                req = req.min(self.get(3));
            } else if req < 0x30 {
                req = 0x30;
            }
            self.set(5, req);
        }
        if self.get(8) != self.get(1) {
            self.set(8, self.get(1));
        }
    }

    /// Reads `frames` into planar `[ch][frames]`; false (output zeroed) on underrun,
    /// pre-buffering or sample-rate mismatch.
    pub fn read(&self, out: &mut [f32], ch: usize, frames: usize, sr: u32) -> bool {
        let fail = |r: &Ring, out: &mut [f32]| {
            r.set(0x39, r.get(0x39).wrapping_add(1));
            out[..ch * frames].fill(0.0);
            r.set(0x3a, 1);
            false
        };
        if self.get(2) == 0 || frames == 0 {
            return false;
        }
        self.sync();
        let size = self.get(5).max(1);
        let mut rd = self.get(7);
        if size <= rd {
            rd = 0;
        }
        self.set(7, rd);
        if sr as i32 != self.get(8) {
            out[..ch * frames].fill(0.0);
            return false;
        }
        let rch = self.channels();
        let n = rch.min(ch);
        let mut avail = self.get(6) - rd;
        if avail < 0 {
            avail += size;
        }
        if self.get(0x3a) != 0 {
            if avail < size >> 1 || avail <= frames as i32 {
                return fail(self, out);
            }
            self.set(0x3a, 0);
        }
        if (frames as i32) > avail {
            return fail(self, out);
        }
        let data = self.data();
        for c in 0..n {
            let mut p = rd;
            for t in 0..frames {
                out[c * frames + t] = unsafe { data.add(p as usize * rch + c).read_volatile() } as f32 / SCALE;
                p += 1;
                if p >= size {
                    p = 0;
                }
            }
        }
        for c in n..ch {
            out[c * frames..(c + 1) * frames].fill(0.0);
        }
        self.set(7, ((rd as usize + frames) % size as usize) as i32);
        true
    }

    /// Writes planar `[ch][frames]`; false when the ring has no room.
    pub fn write(&self, input: &[f32], ch: usize, frames: usize, sr: u32) -> bool {
        if self.get(2) == 0 || frames == 0 {
            return false;
        }
        self.sync();
        let size = self.get(5).max(1);
        let mut wr = self.get(6);
        if size <= wr {
            wr = 0;
        }
        self.set(6, wr);
        if sr as i32 != self.get(8) {
            return false;
        }
        let rch = self.channels();
        let n = rch.min(ch);
        let mut free = self.get(7) - wr;
        if free < 1 {
            free += size;
        }
        if frames as i32 >= free - 2 {
            self.set(0x39, self.get(0x39).wrapping_add(1));
            return false;
        }
        let data = self.data();
        for c in 0..n {
            let mut p = wr;
            for t in 0..frames {
                unsafe { data.add(p as usize * rch + c).write_volatile((input[c * frames + t] * SCALE) as i32) };
                p += 1;
                if p >= size {
                    p = 0;
                }
            }
        }
        self.set(6, ((wr as usize + frames) % size as usize) as i32);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A ring laid out as the driver's, in local memory.
    fn ring(ch: usize, size: usize, sr: i32) -> (Vec<i32>, Ring) {
        let header = 0x40;
        let mut m = vec![0i32; header + ch * size];
        m[0] = size as i32;
        m[1] = sr;
        m[2] = (header * 4) as i32;
        m[3] = size as i32;
        m[4] = ch as i32;
        m[5] = size as i32;
        m[8] = sr;
        let r = Ring(m.as_mut_ptr());
        (m, r)
    }

    #[test]
    fn write_then_read_roundtrip_with_prebuffer() {
        let (_m, r) = ring(2, 96, 48_000);
        let block: Vec<f32> = (0..2 * 16).map(|k| (k as f32 - 16.0) / 64.0).collect();
        let mut out = vec![9f32; 2 * 16];
        r.set(0x3a, 1);
        assert!(!r.read(&mut out, 2, 16, 48_000), "refilling: needs half a ring");
        assert!(out.iter().all(|&x| x == 0.0));
        for _ in 0..4 {
            assert!(r.write(&block, 2, 16, 48_000));
        }
        assert!(r.read(&mut out, 2, 16, 48_000));
        assert_eq!(out, block);
        assert!(!r.read(&mut out, 2, 16, 44_100), "rate mismatch");
    }

    #[test]
    fn write_refuses_without_room() {
        let (_m, r) = ring(1, 48, 48_000);
        let b = vec![0.5f32; 16];
        assert!(r.write(&b, 1, 16, 48_000));
        assert!(r.write(&b, 1, 16, 48_000));
        assert!(!r.write(&b, 1, 16, 48_000), "needs frames + 2 free");
    }
}

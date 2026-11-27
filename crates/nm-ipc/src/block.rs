use std::sync::atomic::{AtomicI32, AtomicU16, Ordering};

use crate::{
    HEADER_SIZE, MAX_FRAMES, NBUF, SAMPLE_BYTES, SLOT_BASE, SLOT_STRIDE, STALE_SLOT_MS, SampleType,
    Variant, hdr, slot,
};

/// Direction of a client audio region, seen from the ASIO host application.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Direction {
    /// Engine → ASIO host (the host's ASIO inputs).
    ToHost = 0,
    /// ASIO host → engine (the host's ASIO outputs).
    FromHost = 1,
}

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum ClaimError {
    #[error("block was created for {found} input channels, driver expects {expected}")]
    InputMismatch { expected: usize, found: usize },
    #[error("block was created for {found} output channels, driver expects {expected}")]
    OutputMismatch { expected: usize, found: usize },
    #[error("all client slots are in use")]
    NoFreeSlot,
}

/// A view over a mapped shared-memory block.
///
/// The block is shared with other processes; every field access goes through an atomic.
pub struct Block {
    base: *mut u8,
    len: usize,
    variant: &'static Variant,
}

// SAFETY: all access to the shared bytes is through atomics or explicit raw copies of audio data.
unsafe impl Send for Block {}
unsafe impl Sync for Block {}

impl Block {
    /// # Safety
    /// `base` must point to at least `variant.mapping_size()` writable bytes, 8-byte aligned,
    /// that stay valid for the lifetime of the `Block`.
    pub unsafe fn from_raw(base: *mut u8, len: usize, variant: &'static Variant) -> Self {
        assert!(len >= variant.mapping_size(), "mapping too small");
        assert_eq!(base as usize % 8, 0, "mapping must be 8-byte aligned");
        Self { base, len, variant }
    }

    pub fn variant(&self) -> &'static Variant {
        self.variant
    }

    /// Atomic access to any 4-byte field of the block (used by the engine side).
    pub(crate) fn i32_field(&self, off: usize) -> &AtomicI32 {
        self.i32_at(off)
    }

    fn i32_at(&self, off: usize) -> &AtomicI32 {
        debug_assert!(off + 4 <= self.len && off % 4 == 0);
        // SAFETY: in bounds and aligned (checked above); AtomicI32 has the layout of i32.
        unsafe { &*(self.base.add(off) as *const AtomicI32) }
    }

    fn u16_at(&self, off: usize) -> &AtomicU16 {
        debug_assert!(off + 2 <= self.len && off % 2 == 0);
        // SAFETY: as above.
        unsafe { &*(self.base.add(off) as *const AtomicU16) }
    }

    /// Writes the header the way a creating process initializes a fresh block.
    pub fn init_header(&self, sample_rate: i32, buffer_size: i32) {
        let v = self.variant;
        self.u16_at(hdr::NB_IN).store(v.channels as u16, Ordering::Relaxed);
        self.u16_at(hdr::NB_OUT).store(v.channels as u16, Ordering::Relaxed);
        self.i32_at(hdr::REGION_IN).store(v.region_size() as i32, Ordering::Relaxed);
        self.i32_at(hdr::REGION_OUT).store(v.region_size() as i32, Ordering::Relaxed);
        self.i32_at(hdr::NBUF).store(NBUF as i32, Ordering::Relaxed);
        self.i32_at(hdr::SAMPLE_RATE).store(sample_rate, Ordering::Relaxed);
        self.i32_at(hdr::BUFFER_SIZE).store(buffer_size, Ordering::Release);
    }

    pub fn engine_running(&self) -> bool {
        self.i32_at(hdr::ENGINE_RUNNING).load(Ordering::Acquire) != 0
    }
    pub fn set_engine_running(&self, running: bool) {
        self.i32_at(hdr::ENGINE_RUNNING).store(running as i32, Ordering::Release);
    }
    pub fn nb_in(&self) -> usize {
        self.u16_at(hdr::NB_IN).load(Ordering::Acquire) as usize
    }
    pub fn nb_out(&self) -> usize {
        self.u16_at(hdr::NB_OUT).load(Ordering::Acquire) as usize
    }
    pub fn sample_type(&self) -> SampleType {
        SampleType::from_raw(self.i32_at(hdr::DATA_TYPE).load(Ordering::Acquire))
    }
    pub fn set_sample_type(&self, t: SampleType) {
        self.i32_at(hdr::DATA_TYPE).store(t.raw(), Ordering::Release);
    }
    pub fn sample_rate(&self) -> i32 {
        self.i32_at(hdr::SAMPLE_RATE).load(Ordering::Acquire)
    }
    pub fn set_sample_rate(&self, sr: i32) {
        self.i32_at(hdr::SAMPLE_RATE).store(sr, Ordering::Release);
    }
    pub fn buffer_size(&self) -> i32 {
        self.i32_at(hdr::BUFFER_SIZE).load(Ordering::Acquire)
    }
    pub fn set_buffer_size(&self, n: i32) {
        self.i32_at(hdr::BUFFER_SIZE).store(n, Ordering::Release);
    }
    fn nbuf(&self) -> usize {
        self.i32_at(hdr::NBUF).load(Ordering::Acquire) as usize
    }

    pub fn slot(&self, client: usize) -> SlotView<'_> {
        assert!(client < self.variant.clients, "client index out of range");
        SlotView { block: self, off: SLOT_BASE + client * SLOT_STRIDE }
    }

    /// Byte offset of ring `ring` of channel `ch` for `client` in direction `dir`.
    pub fn ring_offset(&self, client: usize, dir: Direction, ch: usize, ring: usize) -> usize {
        assert!(ch < self.variant.channels && ring < NBUF);
        let region = self.variant.region_size();
        HEADER_SIZE
            + client * 2 * region
            + dir as usize * region
            + (self.nbuf() * ch * MAX_FRAMES + ring * MAX_FRAMES) * SAMPLE_BYTES
    }

    /// Copies `src` (≤ 2048 samples, raw 32-bit words) into a ring buffer.
    pub fn write_ring(&self, client: usize, dir: Direction, ch: usize, ring: usize, src: &[u32]) {
        assert!(src.len() <= MAX_FRAMES);
        let off = self.ring_offset(client, dir, ch, ring);
        // SAFETY: the ring buffer is in bounds and owned by this side of the handshake
        // while its ready flag is clear.
        unsafe { std::ptr::copy_nonoverlapping(src.as_ptr(), self.base.add(off) as *mut u32, src.len()) }
    }

    /// Copies a ring buffer into `dst` (≤ 2048 samples, raw 32-bit words).
    pub fn read_ring(&self, client: usize, dir: Direction, ch: usize, ring: usize, dst: &mut [u32]) {
        assert!(dst.len() <= MAX_FRAMES);
        let off = self.ring_offset(client, dir, ch, ring);
        // SAFETY: see `write_ring`.
        unsafe { std::ptr::copy_nonoverlapping(self.base.add(off) as *const u32, dst.as_mut_ptr(), dst.len()) }
    }

    /// Claims a client slot (driver side). `now_ms` returns a `GetTickCount`-style clock and
    /// `sleep_ms` sleeps; both are injected so the handshake can be tested deterministically.
    pub fn claim_slot(
        &self,
        mut now_ms: impl FnMut() -> u32,
        mut sleep_ms: impl FnMut(u32),
    ) -> Result<usize, ClaimError> {
        let v = self.variant;
        if self.nb_out() != v.channels {
            return Err(ClaimError::OutputMismatch { expected: v.channels, found: self.nb_out() });
        }
        if self.nb_in() != v.channels {
            return Err(ClaimError::InputMismatch { expected: v.channels, found: self.nb_in() });
        }
        loop {
            for c in 0..v.clients {
                let s = self.slot(c);
                if s.in_use() || s.claim_pending() {
                    continue;
                }
                s.i32(slot::CLAIM).store(1, Ordering::SeqCst);
                sleep_ms(20);
                if !s.in_use() && s.claim_pending() {
                    // VB-Audio Matrix does one 8-byte store (in_use = 1, claim = 0). Setting in_use
                    // before clearing claim keeps "both flags clear" unobservable in between.
                    s.i32(slot::IN_USE).store(1, Ordering::SeqCst);
                    s.i32(slot::CLAIM).store(0, Ordering::SeqCst);
                    s.i32(slot::STATE_BYTE).fetch_and(!0xff, Ordering::SeqCst);
                    return Ok(c);
                }
            }
            // No free slot: reclaim the one with the oldest heartbeat if it is stale.
            let now = now_ms();
            let (oldest, age) = (0..v.clients)
                .map(|c| (c, now.wrapping_sub(self.slot(c).heartbeat())))
                .max_by_key(|&(_, age)| age)
                .expect("variant has at least one client");
            if age <= STALE_SLOT_MS {
                return Err(ClaimError::NoFreeSlot);
            }
            self.slot(oldest).clear_flags();
        }
    }

    /// Releases a client slot (driver side), clearing its host→engine region.
    pub fn release_slot(&self, client: usize) {
        let region = self.variant.region_size();
        let off = HEADER_SIZE + client * 2 * region + region;
        // SAFETY: in bounds; the slot is owned by the caller.
        unsafe { std::ptr::write_bytes(self.base.add(off), 0, region) };
        self.slot(client).clear_flags();
    }
}

/// A client slot descriptor.
pub struct SlotView<'a> {
    block: &'a Block,
    off: usize,
}

impl SlotView<'_> {
    fn i32(&self, field: usize) -> &AtomicI32 {
        self.block.i32_at(self.off + field)
    }
    fn clear_flags(&self) {
        self.i32(slot::CLAIM).store(0, Ordering::SeqCst);
        self.i32(slot::IN_USE).store(0, Ordering::SeqCst);
    }

    pub fn in_use(&self) -> bool {
        self.i32(slot::IN_USE).load(Ordering::Acquire) != 0
    }
    pub fn claim_pending(&self) -> bool {
        self.i32(slot::CLAIM).load(Ordering::Acquire) != 0
    }
    pub fn heartbeat(&self) -> u32 {
        self.i32(slot::HEARTBEAT).load(Ordering::Acquire) as u32
    }
    pub fn set_heartbeat(&self, tick: u32) {
        self.i32(slot::HEARTBEAT).store(tick as i32, Ordering::Release);
    }
    pub fn data_type(&self) -> i32 {
        self.i32(slot::DATA_TYPE).load(Ordering::Acquire)
    }
    pub fn set_data_type(&self, t: i32) {
        self.i32(slot::DATA_TYPE).store(t, Ordering::Release);
    }
    pub fn in_read_index(&self) -> usize {
        self.i32(slot::IN_READ_INDEX).load(Ordering::Acquire) as usize
    }
    pub fn set_in_read_index(&self, i: usize) {
        self.i32(slot::IN_READ_INDEX).store(i as i32, Ordering::Release);
    }
    pub fn out_write_index(&self) -> usize {
        self.i32(slot::OUT_WRITE_INDEX).load(Ordering::Acquire) as usize
    }
    pub fn set_out_write_index(&self, i: usize) {
        self.i32(slot::OUT_WRITE_INDEX).store(i as i32, Ordering::Release);
    }
    pub fn in_ready(&self, k: usize) -> bool {
        self.i32(slot::IN_READY + 4 * k).load(Ordering::Acquire) != 0
    }
    pub fn set_in_ready(&self, k: usize, v: bool) {
        self.i32(slot::IN_READY + 4 * k).store(v as i32, Ordering::Release);
    }
    pub fn out_ready(&self, k: usize) -> bool {
        self.i32(slot::OUT_READY + 4 * k).load(Ordering::Acquire) != 0
    }
    pub fn set_out_ready(&self, k: usize, v: bool) {
        self.i32(slot::OUT_READY + 4 * k).store(v as i32, Ordering::Release);
    }
    /// Sample rate and buffer size the engine stamped on ring `k`.
    pub fn buffer_format(&self, k: usize) -> (i32, i32) {
        (
            self.i32(slot::BUF_SAMPLE_RATE + 4 * k).load(Ordering::Acquire),
            self.i32(slot::BUF_SIZE + 4 * k).load(Ordering::Acquire),
        )
    }
    pub fn set_buffer_format(&self, k: usize, sample_rate: i32, size: i32) {
        self.i32(slot::BUF_SAMPLE_RATE + 4 * k).store(sample_rate, Ordering::Relaxed);
        self.i32(slot::BUF_SIZE + 4 * k).store(size, Ordering::Release);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::VARIANTS;

    fn heap_block(v: &'static Variant) -> (Vec<u64>, Block) {
        let mut mem = vec![0u64; v.mapping_size().div_ceil(8)];
        let len = mem.len() * 8;
        let block = unsafe { Block::from_raw(mem.as_mut_ptr() as *mut u8, len, v) };
        (mem, block)
    }

    #[test]
    fn header_layout_matches_original_defaults() {
        let v = &VARIANTS[0];
        let (mem, b) = heap_block(v);
        b.init_header(44100, 512);
        let bytes: &[u8] = unsafe { std::slice::from_raw_parts(mem.as_ptr() as *const u8, 0x20) };
        // Bytes written by the VB-Audio driver when it creates a VASIO-8 block.
        assert_eq!(&bytes[4..8], &0x0008_0008u32.to_le_bytes());
        assert_eq!(&bytes[0x0c..0x10], &3u32.to_le_bytes());
        assert_eq!(&bytes[0x10..0x14], &0x30000u32.to_le_bytes());
        assert_eq!(&bytes[0x14..0x18], &0x30000u32.to_le_bytes());
        assert_eq!(&bytes[0x18..0x1c], &44100u32.to_le_bytes());
        assert_eq!(&bytes[0x1c..0x20], &512u32.to_le_bytes());
    }

    #[test]
    fn ring_offsets() {
        let v = &VARIANTS[0];
        let (_mem, b) = heap_block(v);
        b.init_header(48000, 256);
        assert_eq!(b.ring_offset(0, Direction::ToHost, 0, 0), 0x280);
        assert_eq!(b.ring_offset(0, Direction::ToHost, 0, 1), 0x280 + 0x2000);
        assert_eq!(b.ring_offset(0, Direction::ToHost, 1, 0), 0x280 + 0x6000);
        assert_eq!(b.ring_offset(0, Direction::FromHost, 0, 0), 0x280 + 0x30000);
        assert_eq!(b.ring_offset(1, Direction::ToHost, 0, 0), 0x280 + 0x60000);
    }

    #[test]
    fn claim_takes_free_slots_then_fails() {
        let v = &VARIANTS[0];
        let (_mem, b) = heap_block(v);
        b.init_header(48000, 256);
        for expected in 0..4 {
            assert_eq!(b.claim_slot(|| 0, |_| {}), Ok(expected));
        }
        assert_eq!(b.claim_slot(|| 0, |_| {}), Err(ClaimError::NoFreeSlot));
    }

    #[test]
    fn claim_reclaims_stale_slot() {
        let v = &VARIANTS[0];
        let (_mem, b) = heap_block(v);
        b.init_header(48000, 256);
        for c in 0..4 {
            b.claim_slot(|| 0, |_| {}).unwrap();
            b.slot(c).set_heartbeat(10_000);
        }
        b.slot(2).set_heartbeat(1_000);
        assert_eq!(b.claim_slot(|| 12_500, |_| {}), Ok(2));
    }

    #[test]
    fn claim_rejects_channel_mismatch() {
        let (_mem, b) = heap_block(&VARIANTS[0]);
        assert!(matches!(b.claim_slot(|| 0, |_| {}), Err(ClaimError::OutputMismatch { .. })));
    }

    #[test]
    fn ring_roundtrip() {
        let (_mem, b) = heap_block(&VARIANTS[0]);
        b.init_header(48000, 4);
        let data = [1.0f32.to_bits(), 2.0f32.to_bits(), 3.0f32.to_bits(), 4.0f32.to_bits()];
        b.write_ring(3, Direction::FromHost, 7, 2, &data);
        let mut out = [0u32; 4];
        b.read_ring(3, Direction::FromHost, 7, 2, &mut out);
        assert_eq!(out, data);
    }
}

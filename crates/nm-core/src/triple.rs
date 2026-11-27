//! Single-producer / single-consumer triple buffer.
//!
//! The control thread writes into a private back buffer and publishes it; the audio thread
//! picks up the newest published buffer without blocking or allocating.

use std::cell::UnsafeCell;
use std::sync::Arc;
use std::sync::atomic::{AtomicU8, Ordering};

const INDEX_MASK: u8 = 0b011;
const DIRTY: u8 = 0b100;

struct Shared<T> {
    bufs: [UnsafeCell<T>; 3],
    /// Index of the "middle" buffer plus the DIRTY bit.
    middle: AtomicU8,
}

// SAFETY: each buffer is owned by exactly one side at a time; ownership changes hands only through
// the atomic swap of `middle`.
unsafe impl<T: Send> Sync for Shared<T> {}

pub struct Writer<T> {
    shared: Arc<Shared<T>>,
    back: u8,
}

pub struct Reader<T> {
    shared: Arc<Shared<T>>,
    front: u8,
}

pub fn triple<T: Clone>(init: T) -> (Writer<T>, Reader<T>) {
    let shared = Arc::new(Shared {
        bufs: [UnsafeCell::new(init.clone()), UnsafeCell::new(init.clone()), UnsafeCell::new(init)],
        middle: AtomicU8::new(1),
    });
    (Writer { shared: shared.clone(), back: 0 }, Reader { shared, front: 2 })
}

impl<T> Writer<T> {
    /// The private back buffer.
    pub fn back(&mut self) -> &mut T {
        // SAFETY: the back buffer is owned exclusively by the writer.
        unsafe { &mut *self.shared.bufs[self.back as usize].get() }
    }
    /// Publishes the back buffer; the previous middle becomes the new back buffer.
    pub fn publish(&mut self) {
        let old = self.shared.middle.swap(self.back | DIRTY, Ordering::AcqRel);
        self.back = old & INDEX_MASK;
    }
}

impl<T> Reader<T> {
    /// Takes the newest published buffer if there is one. Returns true when it changed.
    pub fn update(&mut self) -> bool {
        if self.shared.middle.load(Ordering::Relaxed) & DIRTY == 0 {
            return false;
        }
        let old = self.shared.middle.swap(self.front, Ordering::AcqRel);
        self.front = old & INDEX_MASK;
        true
    }
    pub fn front(&self) -> &T {
        // SAFETY: the front buffer is owned exclusively by the reader.
        unsafe { &*self.shared.bufs[self.front as usize].get() }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn latest_value_wins() {
        let (mut w, mut r) = triple(0);
        assert!(!r.update());
        *w.back() = 1;
        w.publish();
        *w.back() = 2;
        w.publish();
        assert!(r.update());
        assert_eq!(*r.front(), 2);
        assert!(!r.update());
    }
}

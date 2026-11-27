//! Work that must not block the UI thread (device / program enumeration and similar): run on a
//! short-lived thread, result picked up by a later frame.

use std::sync::mpsc::{Receiver, TryRecvError, channel};

pub struct Job<T>(Option<Receiver<T>>);

impl<T: Send + 'static> Job<T> {
    pub const fn idle() -> Self {
        Self(None)
    }

    pub fn running(&self) -> bool {
        self.0.is_some()
    }

    /// Starts `f` on a thread unless a run is in progress.
    pub fn start(&mut self, name: &str, f: impl FnOnce() -> T + Send + 'static) {
        if self.0.is_some() {
            return;
        }
        let (tx, rx) = channel();
        if std::thread::Builder::new().name(name.into()).spawn(move || {
            let _ = tx.send(f());
        }).is_ok() {
            self.0 = Some(rx);
        }
    }

    /// The result, once the run has finished.
    pub fn take(&mut self) -> Option<T> {
        let r = match self.0.as_ref()?.try_recv() {
            Ok(v) => Some(v),
            Err(TryRecvError::Empty) => return None,
            Err(TryRecvError::Disconnected) => None,
        };
        self.0 = None;
        r
    }
}

impl<T: Send + 'static> Default for Job<T> {
    fn default() -> Self {
        Self::idle()
    }
}

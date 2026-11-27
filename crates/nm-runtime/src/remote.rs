//! VBAN service: one UDP socket (the runtime's, see [`Runtime::vban_socket`]) receiving text
//! commands on the "Command1" incoming stream and audio for the incoming VBAN streams.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;

use nm_persist::Settings;

use crate::{Runtime, Source};

/// VBAN service port when VBAN is on (`VBANCommandIn` port, default 6980).
pub fn configured(s: &Settings) -> Option<(u16, String)> {
    if s.vban.status != 1 {
        return None;
    }
    let c = s.vban.command_in.first();
    let port = c.map_or(6980, |c| c.port.clamp(1, 65535) as u16);
    let name = c.filter(|c| c.status == 1).map_or(String::new(), |c| c.name.clone());
    Some((port, name))
}

pub struct Remote {
    pub port: u16,
    /// Command stream name ("" = command input disabled).
    pub stream: String,
    quit: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl Drop for Remote {
    fn drop(&mut self) {
        self.quit.store(true, Ordering::Release);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

/// Starts the receive thread on the runtime's VBAN socket (bound on `port`).
pub fn spawn(rt: Arc<Mutex<Runtime>>, port: u16, stream: String) -> std::io::Result<Remote> {
    let (sock, registry) = {
        let mut r = rt.lock().unwrap();
        (r.vban_socket(port)?, r.vban_in.clone())
    };
    sock.set_read_timeout(Some(Duration::from_millis(100)))?;
    let quit = Arc::new(AtomicBool::new(false));
    let (q, name) = (quit.clone(), stream.clone());
    let thread = std::thread::Builder::new().name("vban".into()).spawn(move || {
        let mut buf = [0u8; 2048];
        while !q.load(Ordering::Acquire) {
            let Ok((n, from)) = sock.recv_from(&mut buf) else { continue };
            let p = &buf[..n];
            if let Some(a) = nm_vban::decode_audio(p) {
                crate::vban::deliver(&registry, &a, from);
                continue;
            }
            // VBAN serial stream "MIDI1" (sub-protocol 0x20) → MIDI map.
            if let Some(h) = nm_vban::Header::parse(p).filter(|h| h.protocol() == nm_vban::Protocol::Serial) {
                let mut r = rt.lock().unwrap();
                let on = r.settings.vban.data_in.first().is_some_and(|d| d.status == 1 && d.name == h.stream_name());
                if on {
                    for m in crate::midi::parse_bytes(&p[nm_vban::HEADER..]) {
                        crate::midi::handle(&mut r, m);
                    }
                }
                continue;
            }
            let Some((h, text)) = nm_vban::decode_text(p) else { continue };
            if name.is_empty() || h.stream_name() != name {
                continue;
            }
            let reply = rt.lock().unwrap().command(Source::Vban, &text);
            if !reply.is_empty() {
                let _ = sock.send_to(&nm_vban::encode_reply(h.frame, &reply), from);
            }
        }
    })?;
    Ok(Remote { port, stream, quit, thread: Some(thread) })
}

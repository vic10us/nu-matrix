//! Streamable HTTP transport on 127.0.0.1: `POST /mcp` with one JSON-RPC message (or a batch)
//! answered with `application/json`; notifications get `202 Accepted`. No server-sent event
//! stream (`GET` returns 405), no sessions. Requests whose `Host` or `Origin` is not this
//! computer are refused, so web pages cannot reach the server through DNS rebinding.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{Ipv4Addr, TcpListener, TcpStream};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::JoinHandle;
use std::time::Duration;

use crate::Server;

/// Largest request body accepted.
const MAX_BODY: usize = 4 << 20;

pub struct HttpServer {
    pub port: u16,
    quit: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl Drop for HttpServer {
    fn drop(&mut self) {
        self.quit.store(true, Ordering::Release);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

impl HttpServer {
    pub fn url(&self) -> String {
        format!("http://127.0.0.1:{}/mcp", self.port)
    }
}

/// Listens on 127.0.0.1:`port` (0 = any free port).
pub fn spawn(server: Arc<Server>, port: u16) -> std::io::Result<HttpServer> {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, port))?;
    let port = listener.local_addr()?.port();
    listener.set_nonblocking(true)?;
    let quit = Arc::new(AtomicBool::new(false));
    let q = quit.clone();
    let thread = std::thread::Builder::new().name("mcp-http".into()).spawn(move || {
        while !q.load(Ordering::Acquire) {
            match listener.accept() {
                Ok((stream, _)) => {
                    let (srv, q) = (server.clone(), q.clone());
                    let _ = std::thread::Builder::new().name("mcp-conn".into()).spawn(move || connection(&srv, stream, &q));
                }
                Err(_) => std::thread::sleep(Duration::from_millis(50)),
            }
        }
    })?;
    Ok(HttpServer { port, quit, thread: Some(thread) })
}

struct Request {
    method: String,
    path: String,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
}

impl Request {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers.iter().find(|(k, _)| k == name).map(|(_, v)| v.as_str())
    }
}

struct Response {
    status: u16,
    content_type: &'static str,
    body: String,
    extra: &'static str,
}

fn reply(status: u16, body: &str) -> Response {
    Response { status, content_type: "text/plain; charset=utf-8", body: body.to_string(), extra: "" }
}

fn connection(server: &Server, stream: TcpStream, quit: &AtomicBool) {
    let _ = stream.set_nonblocking(false);
    let _ = stream.set_read_timeout(Some(Duration::from_secs(60)));
    let Ok(write) = stream.try_clone() else { return };
    let mut write = write;
    let mut reader = BufReader::new(stream);
    while !quit.load(Ordering::Acquire) {
        let req = match read_request(&mut reader) {
            Ok(Some(r)) => r,
            Ok(None) => return,
            Err(resp) => {
                let _ = send(&mut write, &resp, true);
                return;
            }
        };
        let close = req.header("connection").is_some_and(|c| c.eq_ignore_ascii_case("close"));
        let resp = route(server, &req);
        if send(&mut write, &resp, close).is_err() || close {
            return;
        }
    }
}

fn read_request(r: &mut BufReader<TcpStream>) -> Result<Option<Request>, Response> {
    let mut line = String::new();
    match r.read_line(&mut line) {
        Ok(0) | Err(_) => return Ok(None),
        Ok(_) => {}
    }
    let mut parts = line.split_whitespace();
    let (Some(method), Some(target)) = (parts.next(), parts.next()) else { return Err(reply(400, "Bad request")) };
    let mut headers = Vec::new();
    loop {
        let mut h = String::new();
        if r.read_line(&mut h).map_err(|_| reply(400, "Bad request"))? == 0 {
            return Ok(None);
        }
        let h = h.trim_end();
        if h.is_empty() {
            break;
        }
        if let Some((k, v)) = h.split_once(':') {
            headers.push((k.trim().to_ascii_lowercase(), v.trim().to_string()));
        }
        if headers.len() > 100 {
            return Err(reply(431, "Too many headers"));
        }
    }
    let mut req = Request { method: method.to_string(), path: target.split('?').next().unwrap_or("").to_string(), headers, body: Vec::new() };
    if req.header("transfer-encoding").is_some_and(|t| !t.eq_ignore_ascii_case("identity")) {
        return Err(reply(411, "Send the body with Content-Length"));
    }
    let len: usize = req.header("content-length").and_then(|v| v.parse().ok()).unwrap_or(0);
    if len > MAX_BODY {
        return Err(reply(413, "Request too large"));
    }
    req.body = vec![0; len];
    r.read_exact(&mut req.body).map_err(|_| reply(400, "Incomplete body"))?;
    Ok(Some(req))
}

/// `localhost`, `127.0.0.1` or `[::1]`, with or without a port.
fn local_host(h: &str) -> bool {
    let host = if let Some(rest) = h.strip_prefix('[') { rest.split(']').next().map(|x| format!("[{x}]")).unwrap_or_default() } else { h.split(':').next().unwrap_or("").to_string() };
    matches!(host.to_ascii_lowercase().as_str(), "localhost" | "127.0.0.1" | "[::1]")
}

fn local_origin(o: &str) -> bool {
    o.split_once("://").is_some_and(|(scheme, rest)| matches!(scheme, "http" | "https") && local_host(rest.split('/').next().unwrap_or("")))
}

fn route(server: &Server, req: &Request) -> Response {
    if !req.header("host").is_some_and(local_host) {
        return reply(403, "Forbidden: only local requests are served");
    }
    if req.header("origin").is_some_and(|o| o != "null" && !local_origin(o)) {
        return reply(403, "Forbidden: origin not allowed");
    }
    if req.path != "/mcp" && req.path != "/" {
        return reply(404, "Not found: the MCP endpoint is /mcp");
    }
    match req.method.as_str() {
        "POST" => {
            let Ok(text) = std::str::from_utf8(&req.body) else { return reply(400, "Body is not UTF-8") };
            match server.handle_text(text) {
                Some(body) => Response { status: 200, content_type: "application/json", body, extra: "" },
                None => Response { status: 202, content_type: "application/json", body: String::new(), extra: "" },
            }
        }
        "GET" | "DELETE" => Response { extra: "Allow: POST\r\n", ..reply(405, "Method not allowed: this server answers POST requests only") },
        "OPTIONS" => Response { status: 204, content_type: "text/plain", body: String::new(), extra: "Allow: POST, OPTIONS\r\n" },
        _ => Response { extra: "Allow: POST\r\n", ..reply(405, "Method not allowed") },
    }
}

fn send(w: &mut TcpStream, r: &Response, close: bool) -> std::io::Result<()> {
    let reason = match r.status {
        200 => "OK",
        202 => "Accepted",
        204 => "No Content",
        400 => "Bad Request",
        403 => "Forbidden",
        404 => "Not Found",
        405 => "Method Not Allowed",
        411 => "Length Required",
        413 => "Payload Too Large",
        431 => "Request Header Fields Too Large",
        _ => "Error",
    };
    let head = format!(
        "HTTP/1.1 {} {reason}\r\nContent-Type: {}\r\nContent-Length: {}\r\nCache-Control: no-store\r\n{}{}\r\n",
        r.status,
        r.content_type,
        r.body.len(),
        r.extra,
        if close { "Connection: close\r\n" } else { "" }
    );
    w.write_all(head.as_bytes())?;
    w.write_all(r.body.as_bytes())?;
    w.flush()
}

/// Minimal HTTP client for the stdio bridge: one POST, returns (status, body).
pub fn post(port: u16, body: &str) -> std::io::Result<(u16, String)> {
    let mut s = TcpStream::connect((Ipv4Addr::LOCALHOST, port))?;
    s.set_read_timeout(Some(Duration::from_secs(120)))?;
    let head = format!(
        "POST /mcp HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nContent-Type: application/json\r\nAccept: application/json, text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    s.write_all(head.as_bytes())?;
    s.write_all(body.as_bytes())?;
    let mut text = String::new();
    s.read_to_string(&mut text)?;
    let (head, body) = text.split_once("\r\n\r\n").unwrap_or((&text, ""));
    let status = head.split_whitespace().nth(1).and_then(|c| c.parse().ok()).unwrap_or(0);
    Ok((status, body.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn local_checks() {
        assert!(local_host("127.0.0.1:6990"));
        assert!(local_host("localhost"));
        assert!(local_host("[::1]:6990"));
        assert!(!local_host("evil.example:6990"));
        assert!(!local_host("127.0.0.1.evil.example"));
        assert!(local_origin("http://localhost:3000"));
        assert!(!local_origin("https://evil.example"));
    }
}

//! A WebSocket client as much as `slack tail` (RTM) and `slack stream` (the
//! relay's /ws) use of bun's `WebSocket`: open with subprotocols, text
//! frames both ways, pings answered, close codes and reasons as bun reports
//! them in `onclose` (1005 for a close frame without a code, 1006 "Connection
//! ended" for a connection that ends without one, 1002 for a handshake whose
//! subprotocol bun refuses). ws:// over TCP, wss:// over rustls with the
//! platform's verifier (as reqwest, which the Web API calls go through).
//!
//! One thread drives a socket: `read` waits at most the time given, so the
//! caller can keep timers (pings, acks, idleness) between reads.

use crate::config::Env;
use std::io::{ErrorKind, Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::time::{Duration, Instant};

/// RFC 6455's GUID (in two, so no check takes its tail for a Slack id).
const GUID: &str = concat!("258EAFA5-E914-47DA-95CA-C5AB", "0DC85B11");

trait Stream: Read + Write + Send {
    fn tcp(&self) -> &TcpStream;
}

impl Stream for TcpStream {
    fn tcp(&self) -> &TcpStream {
        self
    }
}

impl Stream for rustls::StreamOwned<rustls::ClientConnection, TcpStream> {
    fn tcp(&self) -> &TcpStream {
        &self.sock
    }
}

/// What came off the socket.
pub enum Frame {
    /// A text message (a binary one as its bytes read as UTF-8).
    Text(String),
    /// A binary message (bun gives the handler a Buffer).
    Binary(Vec<u8>),
}

/// How the connection ended: `onclose`'s code and reason.
#[derive(Debug, Clone, PartialEq)]
pub struct Closed {
    pub code: u16,
    pub reason: String,
}

impl Closed {
    fn ended() -> Closed {
        Closed { code: 1006, reason: "Connection ended".into() }
    }
}

/// Why a socket never opened.
#[derive(Debug, PartialEq)]
pub enum NotOpened {
    /// `new WebSocket(url)` throws: not a ws/wss/http/https URL.
    BadUrl,
    /// It was tried and did not open (refused, no upgrade, a subprotocol
    /// refused, no answer in time): `onclose` before `onopen`.
    Failed,
}

pub struct Ws {
    s: Box<dyn Stream>,
    buf: Vec<u8>,
    /// A fragmented message being put together: its opcode and bytes.
    partial: Option<(u8, Vec<u8>)>,
    sent_close: bool,
    closed: Option<Closed>,
}

fn base64(b: &[u8]) -> String {
    const A: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut o = String::new();
    for c in b.chunks(3) {
        let n = (u32::from(c[0]) << 16) | (u32::from(*c.get(1).unwrap_or(&0)) << 8) | u32::from(*c.get(2).unwrap_or(&0));
        for i in 0..4 {
            if i <= c.len() {
                o.push(A[((n >> (18 - 6 * i)) & 63) as usize] as char);
            } else {
                o.push('=');
            }
        }
    }
    o
}

/// `Buffer.from(s, "utf8").toString("base64url")`: no padding.
pub fn base64url(s: &str) -> String {
    base64(s.as_bytes()).trim_end_matches('=').replace('+', "-").replace('/', "_")
}

fn random<const N: usize>() -> [u8; N] {
    use ring::rand::SecureRandom;
    let mut b = [0u8; N];
    let _ = ring::rand::SystemRandom::new().fill(&mut b);
    b
}

fn tls(env: &Env, host: &str, tcp: TcpStream) -> Option<Box<dyn Stream>> {
    let config = crate::netenv::tls_config(env)?;
    let name = rustls::pki_types::ServerName::try_from(host.to_string()).ok()?;
    let conn = rustls::ClientConnection::new(std::sync::Arc::new(config), name).ok()?;
    Some(Box::new(rustls::StreamOwned::new(conn, tcp)))
}

impl Ws {
    /// `new WebSocket(url, protocols)` up to `onopen`, giving up after
    /// `limit`, however slowly the other side answers. `env` gives the
    /// certificate settings (netenv.rs).
    pub fn connect(env: &Env, url: &str, protocols: &[String], limit: Duration) -> Result<Ws, NotOpened> {
        let u = reqwest::Url::parse(url).map_err(|_| NotOpened::BadUrl)?;
        let secure = match u.scheme() {
            "ws" | "http" => false,
            "wss" | "https" => true,
            _ => return Err(NotOpened::BadUrl),
        };
        if u.fragment().is_some() {
            return Err(NotOpened::BadUrl);
        }
        let host = u.host_str().ok_or(NotOpened::BadUrl)?.to_string();
        let port = u.port().unwrap_or(if secure { 443 } else { 80 });
        let deadline = Instant::now() + limit;
        let left = || deadline.saturating_duration_since(Instant::now()).max(Duration::from_millis(1));
        let bare = host.trim_start_matches('[').trim_end_matches(']');
        let addrs: Vec<_> = (bare, port).to_socket_addrs().map_err(|_| NotOpened::Failed)?.collect();
        let mut tcp = None;
        for a in addrs {
            if let Ok(t) = TcpStream::connect_timeout(&a, left()) {
                tcp = Some(t);
                break;
            }
        }
        let tcp = tcp.ok_or(NotOpened::Failed)?;
        let _ = tcp.set_nodelay(true);
        tcp.set_read_timeout(Some(left())).map_err(|_| NotOpened::Failed)?;
        let mut s: Box<dyn Stream> = if secure { tls(env, &host, tcp).ok_or(NotOpened::Failed)? } else { Box::new(tcp) };
        let key = base64(&random::<16>());
        let path = match u.query() {
            Some(q) => format!("{}?{q}", u.path()),
            None => u.path().to_string(),
        };
        let host_header = match u.port() {
            Some(p) => format!("{host}:{p}"),
            None => host.clone(),
        };
        let mut req = format!(
            "GET {path} HTTP/1.1\r\nHost: {host_header}\r\nConnection: Upgrade\r\nUpgrade: websocket\r\nSec-WebSocket-Version: 13\r\nSec-WebSocket-Key: {key}\r\n"
        );
        if !protocols.is_empty() {
            req.push_str(&format!("Sec-WebSocket-Protocol: {}\r\n", protocols.join(", ")));
        }
        req.push_str("\r\n");
        s.write_all(req.as_bytes()).and_then(|()| s.flush()).map_err(|_| NotOpened::Failed)?;
        // The answer's head, up to the empty line; what follows is frames.
        let mut buf = Vec::new();
        let head_end = loop {
            if let Some(i) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                break i;
            }
            if buf.len() > 65536 || Instant::now() >= deadline {
                return Err(NotOpened::Failed);
            }
            let mut chunk = [0u8; 4096];
            s.tcp().set_read_timeout(Some(left())).map_err(|_| NotOpened::Failed)?;
            match s.read(&mut chunk) {
                Ok(0) | Err(_) => return Err(NotOpened::Failed),
                Ok(n) => buf.extend_from_slice(&chunk[..n]),
            }
        };
        let head = String::from_utf8_lossy(&buf[..head_end]).to_string();
        let rest = buf[head_end + 4..].to_vec();
        let mut lines = head.split("\r\n");
        let status = lines.next().unwrap_or("");
        if status.split(' ').nth(1) != Some("101") {
            return Err(NotOpened::Failed);
        }
        let headers: Vec<(String, String)> = lines
            .filter_map(|l| l.split_once(':').map(|(k, v)| (k.trim().to_ascii_lowercase(), v.trim().to_string())))
            .collect();
        let header = |k: &str| headers.iter().find(|(n, _)| n == k).map(|(_, v)| v.as_str());
        let expect = {
            let d = ring::digest::digest(&ring::digest::SHA1_FOR_LEGACY_USE_ONLY, format!("{key}{GUID}").as_bytes());
            base64(d.as_ref())
        };
        if header("sec-websocket-accept") != Some(expect.as_str()) || !header("upgrade").is_some_and(|v| v.eq_ignore_ascii_case("websocket")) {
            return Err(NotOpened::Failed);
        }
        // bun refuses an answer that picks no subprotocol it offered.
        match header("sec-websocket-protocol") {
            None if !protocols.is_empty() => return Err(NotOpened::Failed),
            Some(p) if !protocols.iter().any(|o| o == p) => return Err(NotOpened::Failed),
            _ => {}
        }
        s.tcp().set_read_timeout(None).map_err(|_| NotOpened::Failed)?;
        Ok(Ws { s, buf: rest, partial: None, sent_close: false, closed: None })
    }

    fn send_frame(&mut self, opcode: u8, payload: &[u8]) -> std::io::Result<()> {
        let mut f = vec![0x80 | opcode];
        let n = payload.len();
        if n < 126 {
            f.push(0x80 | n as u8);
        } else if n < 65536 {
            f.push(0x80 | 126);
            f.extend_from_slice(&(n as u16).to_be_bytes());
        } else {
            f.push(0x80 | 127);
            f.extend_from_slice(&(n as u64).to_be_bytes());
        }
        let mask = random::<4>();
        f.extend_from_slice(&mask);
        f.extend(payload.iter().enumerate().map(|(i, b)| b ^ mask[i % 4]));
        self.s.write_all(&f)?;
        self.s.flush()
    }

    /// `ws.send(text)`; an error once the socket is gone (the close event
    /// reports it).
    pub fn send(&mut self, text: &str) -> std::io::Result<()> {
        if self.closed.is_some() || self.sent_close {
            return Err(ErrorKind::NotConnected.into());
        }
        self.send_frame(0x1, text.as_bytes())
    }

    /// `ws.close(code)`: the close frame, without waiting for the answer.
    pub fn close(&mut self, code: u16) {
        if !self.sent_close && self.closed.is_none() {
            self.sent_close = true;
            let _ = self.send_frame(0x8, &code.to_be_bytes());
        }
        let _ = self.s.tcp().shutdown(std::net::Shutdown::Both);
    }

    /// One frame out of the buffer, if a whole one is there.
    fn parse(&mut self) -> Option<(bool, u8, Vec<u8>)> {
        let b = &self.buf;
        if b.len() < 2 {
            return None;
        }
        let fin = b[0] & 0x80 != 0;
        let opcode = b[0] & 0x0f;
        let masked = b[1] & 0x80 != 0;
        let mut len = u64::from(b[1] & 0x7f);
        let mut off: usize = 2;
        if len == 126 {
            if b.len() < 4 {
                return None;
            }
            len = u64::from(u16::from_be_bytes([b[2], b[3]]));
            off = 4;
        } else if len == 127 {
            if b.len() < 10 {
                return None;
            }
            len = u64::from_be_bytes(b[2..10].try_into().ok()?);
            off = 10;
        }
        let mask_at = off;
        if masked {
            off += 4;
        }
        let end = off.checked_add(usize::try_from(len).ok()?)?;
        if b.len() < end {
            return None;
        }
        let mut payload = b[off..end].to_vec();
        if masked {
            let m = [b[mask_at], b[mask_at + 1], b[mask_at + 2], b[mask_at + 3]];
            for (i, x) in payload.iter_mut().enumerate() {
                *x ^= m[i % 4];
            }
        }
        self.buf.drain(..end);
        Some((fin, opcode, payload))
    }

    /// The next message, waiting at most `wait` (`Ok(None)`: nothing yet);
    /// `Err` once the connection is over, with what `onclose` reports.
    pub fn read(&mut self, wait: Duration) -> Result<Option<Frame>, Closed> {
        if let Some(c) = &self.closed {
            return Err(c.clone());
        }
        let deadline = Instant::now() + wait;
        loop {
            while let Some((fin, opcode, payload)) = self.parse() {
                match opcode {
                    0x9 => {
                        let _ = self.send_frame(0xA, &payload);
                    }
                    0xA => {}
                    0x8 => {
                        let code = if payload.len() >= 2 { u16::from_be_bytes([payload[0], payload[1]]) } else { 1005 };
                        let reason = String::from_utf8_lossy(payload.get(2..).unwrap_or(&[])).to_string();
                        if !self.sent_close {
                            self.sent_close = true;
                            let _ = self.send_frame(0x8, payload.get(..2).unwrap_or(&[]));
                        }
                        let _ = self.s.tcp().shutdown(std::net::Shutdown::Both);
                        let c = Closed { code, reason };
                        self.closed = Some(c.clone());
                        return Err(c);
                    }
                    0x0 => {
                        if let Some((op, mut data)) = self.partial.take() {
                            data.extend_from_slice(&payload);
                            if fin {
                                return Ok(Some(message(op, data)));
                            }
                            self.partial = Some((op, data));
                        }
                    }
                    0x1 | 0x2 => {
                        if fin {
                            return Ok(Some(message(opcode, payload)));
                        }
                        self.partial = Some((opcode, payload));
                    }
                    _ => {}
                }
            }
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Ok(None);
            }
            let _ = self.s.tcp().set_read_timeout(Some(left.max(Duration::from_millis(1))));
            let mut chunk = [0u8; 16384];
            match self.s.read(&mut chunk) {
                Ok(0) => {
                    let c = Closed::ended();
                    self.closed = Some(c.clone());
                    return Err(c);
                }
                Ok(n) => self.buf.extend_from_slice(&chunk[..n]),
                Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut | ErrorKind::Interrupted) => {}
                Err(_) => {
                    let c = Closed::ended();
                    self.closed = Some(c.clone());
                    return Err(c);
                }
            }
        }
    }
}

fn message(opcode: u8, data: Vec<u8>) -> Frame {
    if opcode == 0x1 {
        Frame::Text(String::from_utf8_lossy(&data).into_owned())
    } else {
        Frame::Binary(data)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base64_as_buffer_does() {
        assert_eq!(base64(b""), "");
        assert_eq!(base64(b"f"), "Zg==");
        assert_eq!(base64(b"fo"), "Zm8=");
        assert_eq!(base64(b"foo"), "Zm9v");
        assert_eq!(base64url("tok-1"), "dG9rLTE");
        assert_eq!(base64url("\u{ff}\u{fe}?>"), "w7_Dvj8-");
    }

    #[test]
    fn bad_urls_throw() {
        let env = crate::config::Config::for_tests(&[]).env;
        let connect = |url: &str| Ws::connect(&env, url, &[], Duration::from_secs(1));
        assert_eq!(connect("ftp://x/y").err(), Some(NotOpened::BadUrl));
        assert_eq!(connect("not a url").err(), Some(NotOpened::BadUrl));
    }

    #[test]
    fn a_server_that_never_answers_is_given_up_on() {
        let env = crate::config::Config::for_tests(&[]).env;
        // It accepts (the backlog does) and says nothing.
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let at = Instant::now();
        let r = Ws::connect(&env, &format!("ws://{}/", l.local_addr().unwrap()), &[], Duration::from_millis(300));
        assert_eq!(r.err(), Some(NotOpened::Failed));
        assert!(at.elapsed() < Duration::from_secs(20));
    }
}

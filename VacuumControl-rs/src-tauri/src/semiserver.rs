//! The SemiServer link, as module `SPVacPump` -- the old Aachen vacuum app's
//! name, so a PC that ran it already has the `[SPVacPump]` section SemiServer
//! needs in Commands.ini.
//!
//! Its one job is valves on the stage controller: each open / close is sent to
//! the Prober Interface as command 59 (raw controller command) and waited for.
//! Commands sent to this app are answered "no such command".
//!
//! Wire format, as everywhere in PILOT:
//!   "!" + "" + "!" + <length> + "!" + "<Type> <Sender> <Number> [data]"
//! The handshake on connect is the bare client name.
//!
//! The link is opened when real hardware with stage valves is in use and kept
//! up (retried every 5 s) until SemiServer says it is closing (9998) or
//! refuses the name.

use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

pub const CLIENT: &str = "SPVacPump";
const RETRY: Duration = Duration::from_secs(5);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(3);
const NOTE_SERVER_CLOSE: u32 = 9998;
const NO_SUCH_COMMAND: &str = "Error! 9999 No Such Command!";

/// `(text, is_error)` for the app's event log.
pub type LogFn = Arc<dyn Fn(String, bool) + Send + Sync>;

struct Inner {
    writer:    Mutex<Option<TcpStream>>,
    connected: AtomicBool,
    /// The link should be up; the retry thread follows it.
    wanted:    AtomicBool,
    port:      Mutex<u16>,
    /// Who is waiting for the reply to which command number.
    pending:   Mutex<HashMap<u32, Sender<String>>>,
    /// Replies still owed to requests that timed out, per command number.
    /// Replies carry no request id, so the next one(s) for that number are
    /// dropped rather than handed to a later request. If such a reply never
    /// comes, a later request times out instead: the safe way round.
    owed:      Mutex<HashMap<u32, u32>>,
    retry_running: AtomicBool,
    /// The retry thread has already logged that the server is unreachable.
    reported:  AtomicBool,
    log:       LogFn,
}

#[derive(Clone)]
pub struct Link {
    inner: Arc<Inner>,
}

impl Link {
    pub fn new(log: LogFn) -> Self {
        Self {
            inner: Arc::new(Inner {
                writer:    Mutex::new(None),
                connected: AtomicBool::new(false),
                wanted:    AtomicBool::new(false),
                port:      Mutex::new(42424),
                pending:   Mutex::new(HashMap::new()),
                owed:      Mutex::new(HashMap::new()),
                retry_running: AtomicBool::new(false),
                reported:  AtomicBool::new(false),
                log,
            }),
        }
    }

    pub fn is_connected(&self) -> bool { self.inner.connected.load(Ordering::SeqCst) }

    fn log(&self, text: impl Into<String>, err: bool) { (self.inner.log)(text.into(), err) }

    /// Keep the link up to SemiServer on this PC, `port`. Connects now if it
    /// can and keeps retrying in the background.
    pub fn start(&self, port: u16) {
        let changed = std::mem::replace(&mut *self.inner.port.lock().unwrap(), port) != port;
        self.inner.wanted.store(true, Ordering::SeqCst);
        if changed { self.close(); }
        if !self.is_connected() {
            if let Err(e) = self.connect() {
                self.log(format!("SemiServer: {e} — retrying every {} s", RETRY.as_secs()), true);
                self.inner.reported.store(true, Ordering::SeqCst);
            }
        }
        if !self.inner.retry_running.swap(true, Ordering::SeqCst) {
            let me = self.clone();
            std::thread::spawn(move || me.keep_alive());
        }
    }

    /// Drop the link and stop retrying (no stage valves in use any more).
    pub fn stop(&self) {
        self.inner.wanted.store(false, Ordering::SeqCst);
        self.close();
    }

    /// Send command `number` and wait up to `timeout` for its reply. A reply
    /// containing "Error!" is an `Err`.
    pub fn request(&self, number: u32, data: &str, timeout: Duration) -> Result<String, String> {
        if !self.is_connected() {
            return Err("not connected to SemiServer — is PILOT running?".into());
        }
        let message = if data.is_empty() {
            format!("Command {CLIENT} {number}")
        } else {
            format!("Command {CLIENT} {number} {data}")
        };
        let (tx, rx) = mpsc::channel();
        {
            let mut pending = self.inner.pending.lock().unwrap();
            if pending.contains_key(&number) {
                return Err(format!("command {number} is still waiting for its reply"));
            }
            pending.insert(number, tx);
        }
        if let Err(e) = self.write(&message) {
            self.inner.pending.lock().unwrap().remove(&number);
            return Err(e);
        }
        let result = match rx.recv_timeout(timeout) {
            Ok(reply) if reply.contains("Error!") => Err(reply),
            Ok(reply) => Ok(reply),
            Err(RecvTimeoutError::Timeout) => {
                *self.inner.owed.lock().unwrap().entry(number).or_insert(0) += 1;
                Err(format!("no reply to command {number} within {} s", timeout.as_secs()))
            }
            Err(RecvTimeoutError::Disconnected) =>
                Err(format!("the SemiServer link dropped while waiting for command {number}")),
        };
        self.inner.pending.lock().unwrap().remove(&number);
        result
    }

    fn write(&self, message: &str) -> Result<(), String> {
        let mut guard = self.inner.writer.lock().unwrap();
        let sock = guard.as_mut().ok_or("not connected to SemiServer")?;
        sock.write_all(&encode_packet(message))
            .and_then(|_| sock.flush())
            .map_err(|e| format!("SemiServer write failed: {e}"))
    }

    fn connect(&self) -> Result<(), String> {
        let port = *self.inner.port.lock().unwrap();
        let addr: SocketAddr = ([127, 0, 0, 1], port).into();
        let mut sock = TcpStream::connect_timeout(&addr, CONNECT_TIMEOUT)
            .map_err(|e| format!("could not reach SemiServer at {addr}: {e}"))?;
        sock.set_nodelay(true).ok();
        sock.write_all(CLIENT.as_bytes()).and_then(|_| sock.flush())
            .map_err(|e| format!("handshake failed: {e}"))?;
        let reader = sock.try_clone().map_err(|e| format!("could not split the socket: {e}"))?;
        *self.inner.writer.lock().unwrap() = Some(sock);
        self.inner.connected.store(true, Ordering::SeqCst);
        self.inner.reported.store(false, Ordering::SeqCst);
        self.log(format!("Connected to SemiServer ({addr}) as {CLIENT}"), false);
        let me = self.clone();
        std::thread::spawn(move || me.reader_loop(reader));
        Ok(())
    }

    fn close(&self) {
        let was = self.inner.connected.swap(false, Ordering::SeqCst);
        // A new connection starts with nothing owed.
        self.inner.owed.lock().unwrap().clear();
        if let Some(s) = self.inner.writer.lock().unwrap().take() {
            let _ = s.shutdown(std::net::Shutdown::Both);
        }
        self.inner.pending.lock().unwrap().clear();
        if was { self.log("Disconnected from SemiServer", false); }
    }

    fn keep_alive(&self) {
        loop {
            std::thread::sleep(RETRY);
            if !self.inner.wanted.load(Ordering::SeqCst) || self.is_connected() { continue; }
            if let Err(e) = self.connect() {
                if !self.inner.reported.swap(true, Ordering::SeqCst) {
                    self.log(format!("SemiServer: {e} — retrying every {} s", RETRY.as_secs()), true);
                }
            }
        }
    }

    fn reader_loop(&self, mut sock: TcpStream) {
        let opened = Instant::now();
        let mut heard = false;
        let mut buf: Vec<u8> = Vec::with_capacity(4096);
        let mut chunk = [0u8; 4096];
        loop {
            let n = match sock.read(&mut chunk) {
                Ok(0) | Err(_) => break,
                Ok(n) => n,
            };
            buf.extend_from_slice(&chunk[..n]);
            loop {
                match decode_packet(&buf) {
                    Ok(Some((msg, used))) => {
                        buf.drain(..used);
                        heard |= msg.kind != Kind::Response;
                        self.dispatch(msg);
                    }
                    Ok(None) => break,
                    Err(e) => {
                        self.log(format!("SemiServer sent a bad packet ({e}); reconnecting"), true);
                        self.close();
                        return;
                    }
                }
            }
        }
        if self.is_connected() {
            // SemiServer closes a name it has no Commands.ini section for at once.
            if !heard && opened.elapsed() < Duration::from_secs(3) {
                self.inner.wanted.store(false, Ordering::SeqCst);
                self.log(format!("SemiServer refused {CLIENT}: its Commands.ini needs a [{CLIENT}] section. \
                                  Stage valves will not work until it has one. Not retrying."), true);
            } else {
                self.log("SemiServer closed the link", true);
            }
            self.close();
        }
    }

    fn dispatch(&self, msg: Message) {
        match msg.kind {
            Kind::Response => {
                {
                    let mut owed = self.inner.owed.lock().unwrap();
                    if let Some(n) = owed.get_mut(&msg.number).filter(|n| **n > 0) {
                        *n -= 1;
                        drop(owed);
                        self.log(format!("Late reply to command {} ignored: {}", msg.number, msg.data), true);
                        return;
                    }
                }
                if let Some(tx) = self.inner.pending.lock().unwrap().remove(&msg.number) {
                    let _ = tx.send(msg.data);
                }
            }
            Kind::Command => {
                let reply = format!("Response {CLIENT} {} {} {NO_SUCH_COMMAND}", msg.number, msg.sender);
                let _ = self.write(&reply);
            }
            Kind::Notification if msg.number == NOTE_SERVER_CLOSE => {
                self.log("SemiServer is closing", false);
                self.stop();
            }
            Kind::Notification => {}
        }
    }
}

// ── Wire format ─────────────────────────────────────────────────────────────

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind { Command, Response, Notification }

#[derive(Debug)]
struct Message {
    kind:   Kind,
    sender: String,
    number: u32,
    data:   String,
}

fn encode_packet(message: &str) -> Vec<u8> {
    let mut p = format!("!!{}!", message.len()).into_bytes();
    p.extend_from_slice(message.as_bytes());
    p
}

/// The first complete packet in `buf` and the bytes it used; None = wait for more.
fn decode_packet(buf: &[u8]) -> Result<Option<(Message, usize)>, String> {
    if buf.is_empty() { return Ok(None); }
    if buf[0] != b'!' { return Err(format!("packet starts with {:?}", buf[0] as char)); }
    let Some(id_end) = buf[1..].iter().position(|&b| b == b'!').map(|i| i + 1) else { return Ok(None) };
    let Some(len_end) = buf[id_end + 1..].iter().position(|&b| b == b'!').map(|i| i + id_end + 1) else { return Ok(None) };
    let len: usize = std::str::from_utf8(&buf[id_end + 1..len_end]).ok()
        .and_then(|s| s.trim().parse().ok())
        .ok_or("bad length field")?;
    let start = len_end + 1;
    if buf.len() < start + len { return Ok(None); }
    let text = String::from_utf8_lossy(&buf[start..start + len]).to_string();
    Ok(Some((parse_message(&text)?, start + len)))
}

/// "<Type> <Sender...> <Number> [data]". The sender can be several words
/// ("Prober Interface"), so the number is the first all-digit token.
fn parse_message(text: &str) -> Result<Message, String> {
    let text = text.trim();
    let (kind, rest) = text.split_once(' ').ok_or_else(|| format!("message too short: {text:?}"))?;
    let kind = match kind {
        "Command" => Kind::Command,
        "Response" => Kind::Response,
        "Notification" => Kind::Notification,
        other => return Err(format!("unknown message type {other:?}")),
    };
    let tokens: Vec<&str> = rest.split(' ').collect();
    let at = tokens.iter().position(|t| !t.is_empty() && t.bytes().all(|b| b.is_ascii_digit()))
        .ok_or_else(|| format!("no command number in {text:?}"))?;
    Ok(Message {
        kind,
        sender: tokens[..at].join(" ").trim().to_string(),
        number: tokens[at].parse().map_err(|_| "bad command number")?,
        data:   tokens[at + 1..].join(" ").trim().to_string(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_a_multi_word_sender() {
        let p = encode_packet("Response Prober Interface 59 Executed! PIControllerCommand. Command SB3 sent to controller");
        let (m, used) = decode_packet(&p).unwrap().unwrap();
        assert_eq!(used, p.len());
        assert_eq!(m.kind, Kind::Response);
        assert_eq!(m.sender, "Prober Interface");
        assert_eq!(m.number, 59);
        assert!(m.data.starts_with("Executed!"));
    }

    #[test]
    fn waits_for_the_whole_packet() {
        let p = encode_packet("Command PB 1234 x");
        assert!(decode_packet(&p[..p.len() - 1]).unwrap().is_none());
    }
}

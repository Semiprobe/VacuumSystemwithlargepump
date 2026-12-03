//! Real-hardware impl for Agilent rigs. NOT YET TESTED ON HARDWARE.
//!
//!   * Turbo: Agilent TV 1001 Navigator / TwisTorr controller, Agilent serial
//!     protocol (window table: TV 1001 Navigator manual 87-900-945-01,
//!     "RS 232/RS 485 Communication Description").
//!   * Scroll pump: switched by hand (TriScroll 600), or over the same
//!     protocol on its own port (IDP, TriScroll inverter).
//!   * Gauge: FRG-700 on an AGC-100 (ASCII mnemonics) or an XGS-600.
//!   * Foreline gauge: 531 thermocouple on an RGC-100, whose RS-232 output
//!     only sends: a background thread keeps its latest reading.
//!   * Valves: stage-controller outputs switched through SemiServer (PI
//!     command 59), or the turbo controller's vent-valve output (window 122).
//!     Valve positions are not read back: the app shows what it last sent.
//!
//! Agilent serial protocol frame:
//!   STX(0x02) ADDR WIN(3 ASCII digits) COM DATA ETX(0x03) CRC(2 ASCII hex)
//!   ADDR = 0x80 + address (0x80 on RS-232); COM '0' = read, '1' = write.
//!   CRC = XOR of every byte after STX up to and including ETX.
//!   Data: logic 1 char ('0'/'1'), numeric 6 chars zero-padded.
//!   A write is answered with ACK (0x06), or NACK 0x15 / unknown window 0x32 /
//!   data type error 0x33 / out of range 0x34 / window disabled 0x35.
//!   Example from the manual: START = 02 80 30 30 30 31 31 03 42 33.
//!
//! Turbo windows used:
//!   000 start/stop (L)          008 remote (1) / serial (0) operation (L)
//!   100 soft start, 1 = yes (L; writable only while the pump is stopped)
//!   120 rotational frequency setting, Hz (N)
//!   122 vent valve, 1 = closed (L)   125 vent valve by command (1) / automatic (0)
//!   200 pump current, mA (N)    203 driving frequency, Hz (N)
//!   204 pump temperature, °C (N)
//!   205 pump status (N): 0 stop, 1 waiting interlock, 2 starting,
//!       3 auto-tuning, 4 braking, 5 normal, 6 fail
//!   301 cycle number (runs since the last reset)
//! In remote mode (the controller's default) window 000 is read-only and the
//! I/O connector starts the pump: with the cover plug Agilent ships, as soon
//! as it has power. So as soon as the app sees the turbo stopped it switches
//! the controller to serial mode (008 = 0), and the I/O start input no longer
//! starts it. A start refused with "window disabled" also switches it.
//!
//! The first run of a pump is always a soft start (Settings
//! `turbo_first_soft_start_done`, plus a cycle number of 0 on the controller).

use super::{Hardware, Outputs, TurboReading, Valve};
use crate::semiserver::{Link, LogFn};
use crate::settings::{ForelineGauge, GaugeType, PressureUnit, ScrollControl, Settings, ValveDrive};
use crate::state::TurboState;
use anyhow::{anyhow, bail, Result};
use async_trait::async_trait;
use serialport::SerialPort;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::{Relaxed, SeqCst}};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

type Port = Arc<Mutex<Box<dyn SerialPort>>>;

/// PI command 59: send the data, as is, to the stage controller.
const PI_CONTROLLER_COMMAND: u32 = 59;
const VALVE_REPLY_TIMEOUT: Duration = Duration::from_secs(5);

fn open_raw(name: &str, baud: u32, what: &str) -> Result<Box<dyn SerialPort>> {
    serialport::new(name, baud)
        .timeout(Duration::from_millis(300))
        .open()
        .map_err(|e| {
            let text = e.to_string().to_lowercase();
            // Windows: "Access is denied." = another program has the port open.
            if text.contains("denied") || text.contains("busy") {
                anyhow!("{what} on {name}: the port is in use by another program. Close it \
                         (for example Agilent A-Plus / T-Plus, or a terminal program) and try again")
            } else {
                anyhow!("{what} on {name}: {e}")
            }
        })
}

fn open_port(name: &str, baud: u32, what: &str) -> Result<Port> {
    Ok(Arc::new(Mutex::new(open_raw(name, baud, what)?)))
}

/// Runs blocking serial I/O off the async runtime.
async fn blocking<T: Send + 'static>(f: impl FnOnce() -> Result<T> + Send + 'static) -> Result<T> {
    tokio::task::spawn_blocking(f).await.map_err(|e| anyhow!("serial task failed: {e}"))?
}

// ── Agilent serial protocol ─────────────────────────────────────────────────

const STX: u8 = 0x02;
const ETX: u8 = 0x03;
const ACK: u8 = 0x06;
const WIN_DISABLED: u8 = 0x35;

fn agilent_frame(addr: u8, window: u16, write: bool, data: &str) -> Vec<u8> {
    let mut body = vec![0x80 + addr];
    body.extend(format!("{window:03}").bytes());
    body.push(if write { b'1' } else { b'0' });
    body.extend(data.bytes());
    body.push(ETX);
    let crc = body.iter().fold(0u8, |a, b| a ^ b);
    let mut f = vec![STX];
    f.extend(body);
    f.extend(format!("{crc:02X}").bytes());
    f
}

/// Sends a frame and returns the reply's payload: the bytes between ADDR and ETX.
fn agilent_transact(port: &Port, frame: &[u8]) -> Result<Vec<u8>> {
    let mut p = port.lock().unwrap();
    let _ = p.clear(serialport::ClearBuffer::Input);
    p.write_all(frame)?;
    p.flush()?;
    let mut buf = Vec::with_capacity(32);
    let mut byte = [0u8; 1];
    let start = Instant::now();
    // Read through ETX plus the two CRC characters.
    let mut after_etx = None;
    while start.elapsed() < Duration::from_millis(800) {
        if p.read_exact(&mut byte).is_err() { continue; }
        buf.push(byte[0]);
        if after_etx.is_none() && byte[0] == ETX { after_etx = Some(buf.len()); }
        if after_etx.is_some_and(|i| buf.len() >= i + 2) { break; }
    }
    let etx = after_etx.ok_or_else(|| anyhow!("no reply"))?;
    let stx = buf.iter().position(|&b| b == STX).ok_or_else(|| anyhow!("reply without STX"))?;
    if etx < stx + 3 { bail!("reply too short"); }
    if buf.len() < etx + 2 { bail!("reply cut short"); }
    let crc_calc = buf[stx + 1..etx].iter().fold(0u8, |a, b| a ^ b);
    let crc_txt = String::from_utf8_lossy(&buf[etx..etx + 2]).to_string();
    if u8::from_str_radix(&crc_txt, 16).ok() != Some(crc_calc) {
        bail!("reply checksum mismatch");
    }
    Ok(buf[stx + 2..etx - 1].to_vec())
}

/// Writes a window; Err carries the controller's refusal code when there is one.
fn agilent_write_raw(port: &Port, addr: u8, window: u16, data: &str) -> Result<(), (Option<u8>, String)> {
    let reply = agilent_transact(port, &agilent_frame(addr, window, true, data))
        .map_err(|e| (None, format!("window {window}: {e}")))?;
    match reply.first().copied() {
        Some(ACK)  => Ok(()),
        Some(0x15) => Err((Some(0x15), format!("window {window}: refused (NACK)"))),
        Some(0x32) => Err((Some(0x32), format!("window {window}: unknown window"))),
        Some(0x33) => Err((Some(0x33), format!("window {window}: data type error"))),
        Some(0x34) => Err((Some(0x34), format!("window {window}: value out of range"))),
        Some(WIN_DISABLED) => Err((Some(WIN_DISABLED), format!("window {window}: disabled (read-only, or not allowed in this state)"))),
        other => Err((None, format!("window {window}: unexpected reply {other:?}"))),
    }
}

fn agilent_write(port: &Port, addr: u8, window: u16, data: &str) -> Result<()> {
    agilent_write_raw(port, addr, window, data).map_err(|(_, e)| anyhow!(e))
}

/// Reads a numeric window. The reply payload is WIN(3) COM(1) DATA.
fn agilent_read_num(port: &Port, addr: u8, window: u16) -> Result<f64> {
    let reply = agilent_transact(port, &agilent_frame(addr, window, false, ""))?;
    if reply.len() < 5 { bail!("window {window}: short reply"); }
    let txt = String::from_utf8_lossy(&reply[4..]).trim().to_string();
    txt.parse().map_err(|_| anyhow!("window {window}: unreadable value '{txt}'"))
}

/// Start / stop a pump on window 000. A controller in remote mode refuses
/// with "window disabled"; switch it to serial operation (008 = 0) and retry.
/// Returns whether the mode was switched.
fn agilent_start_stop(port: &Port, addr: u8, on: bool) -> Result<bool> {
    let data = if on { "1" } else { "0" };
    match agilent_write_raw(port, addr, 0, data) {
        Ok(()) => Ok(false),
        Err((Some(WIN_DISABLED), _)) => {
            agilent_write(port, addr, 8, "0")
                .map_err(|e| anyhow!("could not switch the controller to serial operation: {e}"))?;
            agilent_write(port, addr, 0, data)
                .map_err(|e| anyhow!("{e} (controller now in serial mode)"))?;
            Ok(true)
        }
        Err((_, e)) => Err(anyhow!(e)),
    }
}

/// Sets Soft Start (window 100) before a start. "Window disabled" means the
/// controller is in remote mode or the pump is still turning: switch to
/// serial operation and try once more. Returns whether the mode was switched.
fn agilent_soft_start(port: &Port, addr: u8, on: bool) -> Result<bool> {
    let data = if on { "1" } else { "0" };
    match agilent_write_raw(port, addr, 100, data) {
        Ok(()) => Ok(false),
        Err((Some(WIN_DISABLED), _)) => {
            agilent_write(port, addr, 8, "0")
                .map_err(|e| anyhow!("could not switch the controller to serial operation: {e}"))?;
            agilent_write_raw(port, addr, 100, data).map_err(|(code, e)| match code {
                Some(WIN_DISABLED) => anyhow!("soft start can only be changed while the turbo is stopped"),
                _ => anyhow!(e),
            })?;
            Ok(true)
        }
        Err((_, e)) => Err(anyhow!(e)),
    }
}

// ── AGC-100 ─────────────────────────────────────────────────────────────────
// Mnemonic protocol: "PR1\r\n" -> ACK CR LF; then ENQ -> "s,±x.xxxxE±xx\r\n".
// Status 0 = OK; 1 under range, 2 over range, 3 sensor error, 4 sensor off,
// 5 no sensor, 6 identification error, 7 FRG error. "UNI" reads the unit:
// 0 mbar, 1 Torr, 2 Pa, 3 micron, 4 hPa (factory default), 5 volt.
// (Agilent manual tqna96e1, ch. 5.) The unit has no RS-232 port: it is a
// virtual COM port over USB-B (FTDI, 115200 baud by default) or over
// Ethernet (Agilent's Ethernet Configuration Tool maps it to a COM port).
// After power-up it streams a reading every second until it receives a
// character, so stray lines can precede the first acknowledgement.

fn read_line(p: &mut Box<dyn SerialPort>, limit: Duration) -> Result<String> {
    let mut buf = Vec::with_capacity(32);
    let mut byte = [0u8; 1];
    let start = Instant::now();
    while start.elapsed() < limit {
        if p.read_exact(&mut byte).is_err() { continue; }
        match byte[0] {
            b'\n' => return Ok(String::from_utf8_lossy(&buf).trim().to_string()),
            b'\r' => {}
            b => buf.push(b),
        }
    }
    bail!("no reply")
}

fn agc_query(port: &Port, mnemonic: &str) -> Result<String> {
    let mut p = port.lock().unwrap();
    agc_exchange(&mut p, mnemonic, true)?.ok_or_else(|| anyhow!("AGC-100: no reply to {mnemonic}"))
}

/// Sends `text` (a mnemonic, with ",parameters" when setting one), waits for
/// the acknowledgement and, when `enquire`, sends ENQ and returns the reply.
/// A setting may not send a reply: that gives `None`.
fn agc_exchange(p: &mut Box<dyn SerialPort>, text: &str, enquire: bool) -> Result<Option<String>> {
    let mnemonic = text.split(',').next().unwrap_or(text);
    let _ = p.clear(serialport::ClearBuffer::Input);
    p.write_all(&[ETX])?; // clears the gauge controller's input buffer
    p.write_all(format!("{text}\r\n").as_bytes())?;
    p.flush()?;
    // Skip any streamed measurement lines still arriving.
    let start = Instant::now();
    loop {
        let left = Duration::from_millis(800).saturating_sub(start.elapsed());
        let line = read_line(p, left)
            .map_err(|_| anyhow!("AGC-100: no acknowledgement to {mnemonic}"))?;
        match line.as_bytes().first() {
            Some(&ACK) => break,
            Some(0x15) => bail!("AGC-100 refused {mnemonic} (NAK)"),
            _ => continue,
        }
    }
    if !enquire { return Ok(None); }
    p.write_all(&[0x05])?; // ENQ
    p.flush()?;
    Ok(read_line(p, Duration::from_millis(800)).ok())
}

/// mbar per unit of the AGC-100's current unit.
fn agc_unit_factor(port: &Port) -> Result<f64> {
    Ok(match agc_query(port, "UNI")?.trim() {
        "0" | "4" => 1.0, // mbar, hPa
        "1" => 1.333_224,
        "2" => 0.01,
        "3" => 1.333_224e-3,
        "5" => bail!("AGC-100 is set to show volts; set its unit to mbar, hPa or Torr"),
        other => bail!("AGC-100 reported an unknown unit '{other}'"),
    })
}

fn agc_read(port: &Port) -> Result<Option<f64>> {
    let line = agc_query(port, "PR1")?;
    let (status, value) = line.split_once(',').ok_or_else(|| anyhow!("AGC-100 reply '{line}'"))?;
    if status.trim() != "0" { return Ok(None); }
    value.trim().parse::<f64>().map(Some).map_err(|_| anyhow!("AGC-100 pressure '{value}'"))
}

// ── XGS-600 ─────────────────────────────────────────────────────────────────
// "#000F\r" (address 00, command 0F) reads every gauge; the reply is
// ">p1,p2,...\r" in the controller's unit. Non-numbers (e.g. NOCBL for
// no cable, OPLDN for an ion gauge that is off) mean no reading.

fn xgs_read_all(port: &Port) -> Result<Vec<Option<f64>>> {
    let mut p = port.lock().unwrap();
    let _ = p.clear(serialport::ClearBuffer::Input);
    p.write_all(b"#000F\r")?;
    p.flush()?;
    let mut buf = Vec::with_capacity(128);
    let mut byte = [0u8; 1];
    let start = Instant::now();
    while start.elapsed() < Duration::from_millis(800) {
        if p.read_exact(&mut byte).is_err() { continue; }
        if byte[0] == b'\r' { break; }
        buf.push(byte[0]);
    }
    let line = String::from_utf8_lossy(&buf).trim().to_string();
    let body = line.strip_prefix('>').ok_or_else(|| anyhow!("XGS-600 reply '{line}'"))?;
    Ok(body.split(',').map(|v| v.trim().parse::<f64>().ok()).collect())
}

// ── RGC-100 (foreline) ──────────────────────────────────────────────────────
// Its RS-232 port only transmits (9600 8N1, "the unit transmits but does not
// receive"), sending the reading shown on its display in its current unit,
// milliTorr or mbar. The exact text is not documented, so a line is read
// tolerantly: the first number in it (with an "E-2" or a bare "-2" exponent)
// and a unit word after it if there is one, otherwise `foreline_unit`.

/// A line of the RGC-100's output as mbar. Ok(None): no number (over range,
/// dashes); Err: a line that is not a reading.
fn parse_rgc_line(line: &str, default_unit: PressureUnit) -> Result<Option<f64>, String> {
    let up = line.trim().to_ascii_uppercase();
    if up.is_empty() { return Err("empty line".into()); }
    if up.contains("ATM") { return Ok(Some(1013.25)); }
    let b = up.as_bytes();
    let Some(start) = b.iter().position(|c| c.is_ascii_digit() || *c == b'.') else {
        return Ok(None);
    };
    let neg = start > 0 && b[start - 1] == b'-';
    let mut i = start;
    while i < b.len() && (b[i].is_ascii_digit() || b[i] == b'.') { i += 1; }
    let mantissa: f64 = up[start..i].parse().map_err(|_| format!("'{line}'"))?;
    // Exponent: "E-2", "E+02", "E2", or "-2" straight after the digits.
    let mut exp = 0i32;
    let mut j = i;
    let has_e = j < b.len() && b[j] == b'E' && j + 1 < b.len()
        && (b[j + 1].is_ascii_digit() || b[j + 1] == b'-' || b[j + 1] == b'+');
    if has_e { j += 1; }
    if j < b.len() && (b[j] == b'-' || b[j] == b'+') && j + 1 < b.len() && b[j + 1].is_ascii_digit() {
        let sign = if b[j] == b'-' { -1 } else { 1 };
        let mut k = j + 1;
        while k < b.len() && b[k].is_ascii_digit() { k += 1; }
        exp = sign * up[j + 1..k].parse::<i32>().map_err(|_| format!("'{line}'"))?;
        i = k;
    } else if has_e {
        let mut k = j;
        while k < b.len() && b[k].is_ascii_digit() { k += 1; }
        exp = up[j..k].parse::<i32>().map_err(|_| format!("'{line}'"))?;
        i = k;
    }
    if neg { return Err(format!("negative reading '{line}'")); }
    let value = mantissa * 10f64.powi(exp);
    let word: String = up[i..].chars().skip_while(|c| !c.is_ascii_alphabetic())
        .take_while(|c| c.is_ascii_alphabetic()).collect();
    let factor = match word.as_str() {
        "MTORR" | "MT" | "MTOR" | "MICRON" | "MICRONS" | "MIC" | "U" => 1.333_224e-3,
        "TORR" | "TOR" | "T" => 1.333_224,
        "MBAR" | "MB" | "HPA" => 1.0,
        "PA" => 0.01,
        "KPA" => 10.0,
        "BAR" => 1000.0,
        _ => default_unit.to_mbar(),
    };
    Ok(Some(value * factor))
}

/// The newest foreline line, kept by a thread that owns the port.
struct Latest { at: Instant, line: String, mbar: Result<Option<f64>, String> }

struct ForelineReader {
    latest: Arc<Mutex<Option<Latest>>>,
    stop:   Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl ForelineReader {
    fn start(mut port: Box<dyn SerialPort>, unit: PressureUnit) -> Self {
        let latest = Arc::new(Mutex::new(None));
        let stop = Arc::new(AtomicBool::new(false));
        let (l, st) = (latest.clone(), stop.clone());
        let thread = std::thread::spawn(move || {
            let mut buf = Vec::with_capacity(64);
            let mut chunk = [0u8; 64];
            while !st.load(Relaxed) {
                let n = match port.read(&mut chunk) {
                    Ok(n) => n,
                    Err(e) if e.kind() == std::io::ErrorKind::TimedOut => continue,
                    Err(_) => { std::thread::sleep(Duration::from_millis(300)); continue; }
                };
                for &c in &chunk[..n] {
                    if c == b'\r' || c == b'\n' {
                        let line = String::from_utf8_lossy(&buf).trim().to_string();
                        buf.clear();
                        if !line.is_empty() {
                            let mbar = parse_rgc_line(&line, unit);
                            *l.lock().unwrap() = Some(Latest { at: Instant::now(), line, mbar });
                        }
                    } else if buf.len() < 128 {
                        buf.push(c);
                    }
                }
            }
        });
        Self { latest, stop, thread: Some(thread) }
    }
}

impl Drop for ForelineReader {
    /// Let go of the port, so new settings can open it again.
    fn drop(&mut self) {
        self.stop.store(true, Relaxed);
        if let Some(t) = self.thread.take() { let _ = t.join(); }
    }
}

/// How old the last foreline line may be before the reading counts as lost.
const FORELINE_STALE: Duration = Duration::from_secs(5);

// ── Hardware ────────────────────────────────────────────────────────────────

pub struct RealHardware {
    set:         Settings,
    turbo:       Port,
    nominal_hz:  Mutex<Option<f64>>,
    scroll:      Option<Port>,
    gauge:       Port,
    /// AGC-100: mbar per unit of its display unit, and the `agc_gen` it
    /// was read at.
    agc_factor:  Mutex<Option<(u64, f64)>>,
    /// Bumped (with the port held) whenever the AGC-100 screen may have
    /// changed the unit, so a reading in the new unit is never scaled with
    /// the old factor.
    agc_gen:     Arc<AtomicU64>,
    foreline:    Option<ForelineReader>,
    /// The first foreline reading has been logged (shows how it was read).
    foreline_logged: AtomicBool,
    link:        Link,
    log:         LogFn,
    out:         Mutex<Outputs>,
    /// Computer (serial) control of the turbo has been checked / taken.
    serial_checked: AtomicBool,
    /// "Running under its own control" has been logged.
    remote_warned:  AtomicBool,
    /// The pump's first-run soft start has reached full speed.
    first_done:     AtomicBool,
    /// The app started the turbo in soft start; not at full speed yet.
    soft_pending:   AtomicBool,
}

impl RealHardware {
    /// Opens the serial ports. `link` is the SemiServer link, started here
    /// when a valve is on the stage controller.
    pub fn open(set: &Settings, link: Link, log: LogFn) -> Result<Self> {
        set.validate().map_err(|e| anyhow!(e))?;
        let turbo = open_port(&set.turbo_port, set.turbo_baud, "Turbo controller")?;
        let gauge_name = match set.gauge_type { GaugeType::Agc100 => "AGC-100", GaugeType::Xgs600 => "XGS-600" };
        let gauge = open_port(&set.gauge_port, set.gauge_baud, &format!("{gauge_name} gauge controller"))?;
        let scroll = match set.scroll_control {
            ScrollControl::Manual => None,
            ScrollControl::Serial => Some(open_port(&set.scroll_port, set.scroll_baud, "Scroll pump")?),
        };
        let foreline = match set.foreline_gauge {
            ForelineGauge::None => None,
            ForelineGauge::Rgc100 => Some(ForelineReader::start(
                open_raw(&set.foreline_port, set.foreline_baud, "Foreline gauge (RGC-100)")?,
                set.foreline_unit)),
        };
        if set.uses_stage_valves() { link.start(set.semiserver_port); } else { link.stop(); }
        // No position feedback: every fitted valve is unknown until commanded.
        let mut out = Outputs::default();
        for v in Valve::ALL { out.unknown.set(v, set.fitted(v)); }
        Ok(Self {
            set: set.clone(),
            turbo,
            nominal_hz: Mutex::new((set.turbo_nominal_hz > 0).then_some(set.turbo_nominal_hz as f64)),
            scroll,
            gauge,
            agc_factor: Mutex::new(None),
            agc_gen:    Arc::new(AtomicU64::new(0)),
            foreline,
            foreline_logged: AtomicBool::new(false),
            link,
            log,
            out: Mutex::new(out),
            serial_checked: AtomicBool::new(false),
            remote_warned:  AtomicBool::new(false),
            first_done:     AtomicBool::new(set.turbo_first_soft_start_done),
            soft_pending:   AtomicBool::new(false),
        })
    }

    /// Take the turbo over from its I/O connector: switch the controller to
    /// serial operation while it is stopped, so a start input (the shipped
    /// cover plug wires it on) cannot start the pump. Leaves a running pump
    /// alone; the app takes it over at the next start or stop.
    async fn take_serial_control(&self, status: i64) {
        if status != 0 && status != 1 {
            if !self.remote_warned.swap(true, Relaxed) {
                (self.log)("Turbo is running and was not started by this app; it is taken over at the next Start or Stop".into(), true);
            }
            return;
        }
        self.serial_checked.store(true, Relaxed);
        let (port, addr) = (self.turbo.clone(), self.set.turbo_address);
        let r = blocking(move || {
            if agilent_read_num(&port, addr, 8).unwrap_or(1.0) == 0.0 { return Ok(false); }
            agilent_write(&port, addr, 8, "0")?;      // serial operation
            agilent_write(&port, addr, 0, "0")?;      // and stopped
            Ok(true)
        }).await;
        match r {
            Ok(true) => (self.log)("Turbo controller switched to computer control (serial mode): its I/O connector no longer starts the pump".into(), false),
            Ok(false) => {}
            Err(e) => (self.log)(format!("Turbo: could not switch the controller to computer control ({e}); its I/O connector may still start the pump"), true),
        }
    }

    /// Whether the next start must be a soft start, and why.
    async fn soft_start_reason(&self) -> Option<&'static str> {
        if self.set.turbo_soft_start { return Some("soft start is on in Settings"); }
        if !self.first_done.load(Relaxed) { return Some("this is the pump's first run"); }
        if self.turbo_num(301).await.ok() == Some(0.0) { return Some("the controller has no runs recorded"); }
        None
    }

    fn turbo_num(&self, window: u16) -> impl std::future::Future<Output = Result<f64>> {
        let (port, addr) = (self.turbo.clone(), self.set.turbo_address);
        blocking(move || agilent_read_num(&port, addr, window))
    }

    fn record(&self, valve: Valve, open: bool) {
        self.out.lock().unwrap().set_valve(valve, open);
    }

    /// A command failed or went unanswered: it may or may not have acted.
    fn lose(&self, valve: Valve) {
        self.out.lock().unwrap().unknown.set(valve, true);
    }
}

#[async_trait]
impl Hardware for RealHardware {
    async fn read_chamber(&self) -> Result<Option<f64>> {
        let port = self.gauge.clone();
        match self.set.gauge_type {
            GaugeType::Agc100 => {
                for _ in 0..3 {
                    let gen = self.agc_gen.load(SeqCst);
                    let known = *self.agc_factor.lock().unwrap();
                    let factor = match known {
                        Some((g, f)) if g == gen => f,
                        _ => {
                            let p = port.clone();
                            let f = blocking(move || agc_unit_factor(&p)).await?;
                            *self.agc_factor.lock().unwrap() = Some((gen, f));
                            f
                        }
                    };
                    let p = port.clone();
                    let value = blocking(move || agc_read(&p)).await?;
                    // The unit changed meanwhile: read again in the new unit.
                    if self.agc_gen.load(SeqCst) == gen { return Ok(value.map(|v| v * factor)); }
                }
                bail!("AGC-100: its pressure unit kept changing")
            }
            GaugeType::Xgs600 => {
                let all = blocking(move || xgs_read_all(&port)).await?;
                let index = self.set.gauge_index.max(1) as usize - 1;
                let unit: PressureUnit = self.set.gauge_unit;
                Ok(all.get(index).copied().flatten().map(|v| v * unit.to_mbar()))
            }
        }
    }

    async fn agc(&self, mnemonic: &str, args: Option<&str>) -> Result<String> {
        if self.set.gauge_type != GaugeType::Agc100 {
            bail!("The gauge controller in Settings is an XGS-600, not an AGC-100");
        }
        let text = match args { Some(a) => format!("{mnemonic},{a}"), None => mnemonic.to_string() };
        // A new unit (or the factory settings, which reset it) changes what
        // the chamber reading must be scaled by.
        let unit_change = args.is_some() && (mnemonic == "UNI" || mnemonic == "SAV");
        // SAV only acknowledges; everything else answers ENQ.
        let enquire = mnemonic != "SAV";
        let (port, gen) = (self.gauge.clone(), self.agc_gen.clone());
        let reply = blocking(move || {
            let mut p = port.lock().unwrap();
            let r = agc_exchange(&mut p, &text, enquire);
            if unit_change { gen.fetch_add(1, SeqCst); }
            r
        }).await?;
        match reply {
            Some(r) => Ok(r),
            None if args.is_some() || !enquire => Ok(String::new()),
            None => bail!("AGC-100: no reply to {mnemonic}"),
        }
    }

    async fn read_foreline(&self) -> Result<Option<f64>> {
        let Some(reader) = &self.foreline else { return Ok(None) };
        let guard = reader.latest.lock().unwrap();
        let Some(latest) = guard.as_ref() else {
            bail!("RGC-100: nothing received yet (check its RS-232 cable, and that it has the RS-232 option; it sends at 9600 baud)");
        };
        if latest.at.elapsed() > FORELINE_STALE {
            bail!("RGC-100: readings stopped arriving (check its RS-232 cable and power)");
        }
        let value = match latest.mbar.clone() {
            Ok(v) => v,
            Err(_) => {
                if !self.foreline_logged.swap(true, Relaxed) {
                    (self.log)(format!("Foreline gauge (RGC-100) sends '{}', which is not a pressure reading", latest.line), true);
                }
                bail!("RGC-100: its output is not a pressure reading (check the baud rate: 9600)");
            }
        };
        if !self.foreline_logged.swap(true, Relaxed) {
            let shown = value.map(|v| format!("{v:.2e} mbar")).unwrap_or_else(|| "no reading (over range)".into());
            (self.log)(format!("Foreline gauge (RGC-100) sends '{}': read as {shown}", latest.line), false);
        }
        Ok(value)
    }

    async fn read_turbo(&self) -> Result<TurboReading> {
        let nominal = { *self.nominal_hz.lock().unwrap() };
        let nominal = match nominal {
            Some(n) => n,
            None => {
                let n = self.turbo_num(120).await?;
                *self.nominal_hz.lock().unwrap() = Some(n);
                n
            }
        };
        let hz     = self.turbo_num(203).await?;
        let status = self.turbo_num(205).await? as i64;
        if !self.serial_checked.load(Relaxed) { self.take_serial_control(status).await; }
        let ma     = self.turbo_num(200).await.unwrap_or(0.0);
        let temp   = self.turbo_num(204).await.ok();

        let speed_pct = if nominal > 0.0 { (hz / nominal * 100.0).clamp(0.0, 110.0) } else { 0.0 };
        let (state, powered) = match status {
            0 => (TurboState::Stopped, false),
            1 => (TurboState::Stopped, true),     // start given, waiting on its interlock input
            2 | 3 => (TurboState::Accelerating, true),
            4 => (TurboState::Decelerating, false),
            5 => (TurboState::AtSpeed, true),
            _ => (TurboState::Faulted, false),
        };
        // A soft start the app gave has reached full speed: the first run is done.
        let soft_start_completed = status == 5 && self.soft_pending.swap(false, Relaxed);
        if soft_start_completed { self.first_done.store(true, Relaxed); }
        Ok(TurboReading { speed_pct, current_a: ma / 1000.0, temp_c: temp, state, powered, soft_start_completed })
    }

    fn outputs(&self) -> Outputs { *self.out.lock().unwrap() }

    async fn set_valve(&self, valve: Valve, open: bool) -> Result<()> {
        let (drive, open_cmd, close_cmd) = self.set.valve(valve);
        match drive {
            ValveDrive::None => bail!("{} is not fitted (Settings)", valve.label()),
            ValveDrive::Stage => {
                let text = if open { open_cmd } else { close_cmd }.trim().to_string();
                let link = self.link.clone();
                blocking(move || {
                    link.request(PI_CONTROLLER_COMMAND, &text, VALVE_REPLY_TIMEOUT).map_err(|e| anyhow!(e))
                }).await
                    .map_err(|e| { self.lose(valve); anyhow!("{}: {e} (position now unknown)", valve.label()) })?;
            }
            ValveDrive::TurboVent => {
                let (port, addr) = (self.turbo.clone(), self.set.turbo_address);
                blocking(move || {
                    // Vent valve on command (not automatic on stop), then 1 = closed.
                    agilent_write(&port, addr, 125, "1")?;
                    agilent_write(&port, addr, 122, if open { "0" } else { "1" })
                }).await
                    .map_err(|e| { self.lose(valve); anyhow!("{}: {e} (position now unknown)", valve.label()) })?;
            }
        }
        self.record(valve, open);
        Ok(())
    }

    async fn set_turbo(&self, on: bool) -> Result<()> {
        let (port, addr) = (self.turbo.clone(), self.set.turbo_address);
        // Soft start can only be set while the pump is stopped; a pump that is
        // already turning just gets the start command.
        let stopped = on && matches!(self.turbo_num(205).await.map(|s| s as i64), Ok(0) | Ok(1));
        let mut soft = false;
        if stopped {
            let reason = self.soft_start_reason().await;
            soft = reason.is_some();
            let p = port.clone();
            match blocking(move || agilent_soft_start(&p, addr, soft)).await {
                Ok(switched) => {
                    if switched {
                        (self.log)("Turbo controller was in remote mode; switched it to serial operation (window 008)".into(), false);
                    }
                    if let Some(why) = reason {
                        (self.log)(format!("Turbo soft start ({why}): it runs up in steps, about 30 min to full speed"), false);
                    }
                }
                // Asked for a soft start and could not set it: do not start hard.
                Err(e) if soft => bail!("Turbo: soft start not set ({e}); not started"),
                // Soft start off but not writable (pump still turning): start anyway.
                Err(e) => (self.log)(format!("Turbo: could not clear soft start ({e})"), true),
            }
        }
        let switched = blocking(move || agilent_start_stop(&port, addr, on)).await
            .map_err(|e| anyhow!("Turbo: {e}"))?;
        if switched {
            (self.log)("Turbo controller was in remote mode; switched it to serial operation (window 008)".into(), false);
        }
        self.serial_checked.store(true, Relaxed);
        if on { if soft { self.soft_pending.store(true, Relaxed); } } else { self.soft_pending.store(false, Relaxed); }
        Ok(())
    }

    async fn set_scroll(&self, on: bool) -> Result<()> {
        if let Some(port) = self.scroll.clone() {
            let addr = self.set.scroll_address;
            let switched = blocking(move || agilent_start_stop(&port, addr, on)).await
                .map_err(|e| anyhow!("Scroll pump: {e}"))?;
            if switched {
                (self.log)("Scroll pump was in remote mode; switched it to serial operation (window 008)".into(), false);
            }
        }
        // Hand-switched: the operator has just confirmed it.
        self.out.lock().unwrap().scroll_on = on;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The START frame printed in the TV 1001 Navigator manual.
    #[test]
    fn start_frame_matches_the_manual() {
        assert_eq!(agilent_frame(0, 0, true, "1"),
                   vec![0x02, 0x80, 0x30, 0x30, 0x30, 0x31, 0x31, 0x03, 0x42, 0x33]);
        assert_eq!(agilent_frame(0, 0, true, "0"),
                   vec![0x02, 0x80, 0x30, 0x30, 0x30, 0x31, 0x30, 0x03, 0x42, 0x32]);
    }

    /// The SOFT-START ON / OFF frames printed in the manual (window 100).
    #[test]
    fn soft_start_frames_match_the_manual() {
        assert_eq!(agilent_frame(0, 100, true, "1"),
                   vec![0x02, 0x80, 0x31, 0x30, 0x30, 0x31, 0x31, 0x03, 0x42, 0x32]);
        assert_eq!(agilent_frame(0, 100, true, "0"),
                   vec![0x02, 0x80, 0x31, 0x30, 0x30, 0x31, 0x30, 0x03, 0x42, 0x33]);
    }

    /// The RGC-100's output text is not documented: the likely forms all read.
    #[test]
    fn rgc_lines_read_in_any_likely_format() {
        let mbar = PressureUnit::Mbar;
        let close = |a: Option<f64>, b: f64| (a.unwrap() - b).abs() <= b * 1e-6;
        assert!(close(parse_rgc_line("1.2E-2", mbar).unwrap(), 1.2e-2));
        assert!(close(parse_rgc_line(" 1.2E-02 MBAR", mbar).unwrap(), 1.2e-2));
        assert!(close(parse_rgc_line("1.2-2", mbar).unwrap(), 1.2e-2));
        assert!(close(parse_rgc_line("37 MT", mbar).unwrap(), 37.0 * 1.333_224e-3));
        assert!(close(parse_rgc_line("37 mTorr", mbar).unwrap(), 37.0 * 1.333_224e-3));
        assert!(close(parse_rgc_line("760 TORR", mbar).unwrap(), 760.0 * 1.333_224));
        assert!(close(parse_rgc_line("1.0E+3", mbar).unwrap(), 1000.0));
        assert!(close(parse_rgc_line("ATM", mbar).unwrap(), 1013.25));
        // A line without a unit is in the configured one.
        assert!(close(parse_rgc_line("37", PressureUnit::MilliTorr).unwrap(), 37.0 * 1.333_224e-3));
        assert_eq!(parse_rgc_line("----", mbar).unwrap(), None);
        assert!(parse_rgc_line("", mbar).is_err());
    }

    #[test]
    fn soft_start_extends_the_spin_up_timeout() {
        let mut set = Settings { turbo_accel_timeout_s: 900, demo_mode: false,
                                 turbo_first_soft_start_done: true, ..Settings::default() };
        assert_eq!(set.turbo_spinup_timeout_s(), 900);
        set.turbo_soft_start = true;
        assert_eq!(set.turbo_spinup_timeout_s(), 2700);
        set.turbo_accel_timeout_s = 0; // no timeout stays no timeout
        assert_eq!(set.turbo_spinup_timeout_s(), 0);
    }

    /// A new pump's first run is always a soft start (real hardware only),
    /// until that run has been recorded as done.
    #[test]
    fn first_run_is_a_soft_start() {
        let mut set = Settings { turbo_accel_timeout_s: 900, demo_mode: false, ..Settings::default() };
        assert!(set.soft_start_due(), "a new pump starts soft");
        assert_eq!(set.turbo_spinup_timeout_s(), 2700);
        set.turbo_first_soft_start_done = true;
        assert!(!set.soft_start_due(), "later starts are normal");
        set.turbo_soft_start = true;
        assert!(set.soft_start_due(), "unless soft start is asked for");
        let demo = Settings { demo_mode: true, ..Settings::default() };
        assert!(!demo.soft_start_due(), "the simulator is not slowed down by it");
    }
}

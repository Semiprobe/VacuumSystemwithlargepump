# Device links and protocols (VacuumControl-rs)

All real-device code is in `VacuumControl-rs/src-tauri/src/hardware/real.rs`; the simulator is
`hardware/demo.rs`. Serial ports are opened 8N1 (serialport crate defaults) with a 300 ms read timeout
(`open_raw`). Every transaction runs in `tokio::task::spawn_blocking` and holds that port's mutex for its whole
exchange, so the poll loop, the sequences and the AGC-100 screen never interleave bytes on one port.

If a port open fails with "denied"/"busy", the error says the port is in use by another program and names Agilent
A-Plus / T-Plus or a terminal program.

| Device | Port setting | Protocol | Code |
|---|---|---|---|
| Turbo controller (TV 1001 Navigator / TwisTorr) | `turbo_port` @ `turbo_baud` (COM3, 9600) | Agilent binary-framed serial protocol | `agilent_*`, `RealHardware::read_turbo/set_turbo` |
| Scroll pump (serial mode only) | `scroll_port` | Same Agilent protocol, window 000 | `RealHardware::set_scroll` |
| Chamber gauge: AGC-100 | `gauge_port` @ 115200 | ASCII mnemonics + ACK/ENQ | `agc_*` |
| Chamber gauge: XGS-600 | `gauge_port` | ASCII `#000F` | `xgs_read_all` |
| Foreline gauge: RGC-100 | `foreline_port` @ 9600 | Transmit-only text stream | `parse_rgc_line`, `ForelineReader` |
| Valves (Stage drive) | SemiServer TCP | PI command 59 | `semiserver.rs`, `RealHardware::set_valve` |
| Vent valve (TurboVent drive) | turbo port | Agilent windows 125, 122 | `RealHardware::set_valve` |

---

## Agilent turbo / scroll serial protocol

Frame (`agilent_frame`):

```
STX(0x02) ADDR WIN(3 ASCII digits) COM DATA ETX(0x03) CRC(2 ASCII hex)
ADDR = 0x80 + address        (0x80 on RS-232)
COM  = '0' read, '1' write
CRC  = XOR of every byte after STX up to and including ETX, sent as 2 upper-case hex chars
DATA = logic: '0'/'1'; numeric: 6 chars zero-padded
```

Example (unit test `start_frame_matches_the_manual`): START = `02 80 30 30 30 31 31 03 42 33`.

`agilent_transact`: clears input, writes the frame, reads byte by byte for up to 800 ms until ETX plus two CRC
characters, checks the CRC, and returns the payload between ADDR and ETX (WIN, COM, DATA). Errors: "no reply",
"reply without STX", "reply too short", "reply cut short", "reply checksum mismatch".

Write replies (`agilent_write_raw`): first payload byte `0x06` ACK = ok; `0x15` NACK, `0x32` unknown window,
`0x33` data type error, `0x34` out of range, `0x35` window disabled.

Reads (`agilent_read_num`): payload is `WIN(3) COM(1) DATA`; DATA is trimmed and parsed as a float.

### Windows used

| Window | Type | Use |
|---|---|---|
| 000 | L | Start (`1`) / stop (`0`) |
| 008 | L | `1` remote (I/O connector), `0` serial operation |
| 100 | L | Soft start (`1` yes); writable only while stopped |
| 120 | N | Rotational frequency setting, Hz = full speed (read once, cached) |
| 122 | L | Vent valve, `1` = closed |
| 125 | L | Vent valve by command (`1`) / automatic (`0`) |
| 200 | N | Pump current, mA |
| 203 | N | Driving frequency, Hz |
| 204 | N | Pump temperature, °C |
| 205 | N | Status: 0 stop, 1 waiting interlock, 2 starting, 3 auto-tuning, 4 braking, 5 normal, 6 fail |
| 301 | N | Cycle number (runs since last reset) |

### Remote vs serial mode

In remote mode (factory default) window 000 is read-only and the I/O connector starts the pump (with Agilent's
cover plug, as soon as it has power). The code takes control:

- `take_serial_control` (called by `read_turbo` until done once): if status is 0 or 1 and window 008 is not 0,
  writes `008=0` then `000=0` and logs "switched to computer control". If the pump is running (other status) it
  logs once that it is "taken over at the next Start or Stop" and leaves it alone.
- `agilent_start_stop` / `agilent_soft_start`: if the write is refused with "window disabled" (0x35), write
  `008=0` and retry once; log that the mode was switched.

### Reading the turbo (`read_turbo`)

Reads 120 (once), 203, 205, then 200 (error → 0) and 204 (error → None).
`speed_pct = hz / nominal × 100`, clamped 0..110. Status mapping:

| 205 | TurboState | powered |
|---|---|---|
| 0 | Stopped | false |
| 1 | Stopped | **true** (start given, waiting on interlock input) |
| 2, 3 | Accelerating | true |
| 4 | Decelerating | false |
| 5 | AtSpeed | true |
| other (6 fail) | Faulted | false |

### Starting the turbo (`set_turbo(true)`)

1. Read 205; only if 0 or 1 ("stopped") is soft start handled.
2. `soft_start_reason`: soft start if `turbo_soft_start` is on, or the first run is not yet done
   (`turbo_first_soft_start_done` / in-memory flag), or window 301 reads 0.
3. Write window 100 = `1`/`0`. If a soft start was wanted and could not be set → **error, turbo not started**.
   If clearing soft start failed → logged, start continues.
4. Write `000=1` (with the remote-mode fallback).
5. If soft, `soft_pending` is set; the first reading with status 5 afterwards sets `soft_start_completed`, which the
   poll loop turns into `turbo_first_soft_start_done = true` saved to settings.

Stop = write `000=0`.

Soft start run-up is about 30 min (150, 250 … 650 Hz, 300 s per step per the comment), so
`Settings::turbo_spinup_timeout_s` adds 1800 s to `turbo_accel_timeout_s` when a soft start is due.

### Scroll pump

- `ScrollControl::Serial`: `agilent_start_stop` on `scroll_port` / `scroll_address`, then the output flag is set.
- `ScrollControl::Manual`: no I/O; `set_scroll` just records what the operator confirmed with the CONFIRM ON/OFF
  button.

---

## AGC-100 (chamber gauge, default)

From the code comments: the AGC-100 has no RS-232 port; the PC sees a virtual COM port over USB-B (FTDI, 115200 by
default) or over Ethernet (Agilent Ethernet Configuration Tool). After power-up it streams a reading every second
until it receives a character.

Exchange (`agc_exchange`):

```
→ ETX (0x03)                      clears the controller's input buffer
→ "<MNEMONIC>[,<args>]\r\n"
← lines until one starts with ACK (0x06) [ok] or NAK (0x15) [error]; others (streamed readings) skipped; 800 ms
→ ENQ (0x05)                      only when a reply is wanted
← "<reply>\r\n"                   800 ms; a missing reply gives None
```

- Chamber reading: `PR1` → `status,value`. Status `0` = valid; any other status → no reading (None).
  Status codes (comment): 1 under range, 2 over range, 3 sensor error, 4 sensor off, 5 no sensor,
  6 identification error, 7 FRG error.
- Unit: `UNI` → factor to mbar: 0 mbar / 4 hPa = 1; 1 Torr = 1.333224; 2 Pa = 0.01; 3 micron = 1.333224e-3;
  5 volt → **error** ("set its unit to mbar, hPa or Torr").
- Unit caching: the factor is cached together with a generation counter `agc_gen`. The AGC-100 screen bumps the
  counter (while holding the port) whenever it sets `UNI` or `SAV`. `read_chamber` re-reads `UNI` when the counter
  moved, and discards a reading if the counter changed during it (up to 3 tries, then "its pressure unit kept
  changing").

### AGC-100 screen backend (`commands::agc_command` → `Hardware::agc`)

- Mnemonic is upper-cased and must be in `AGC_READ` (`PR1 SPS TID AYT ERR RHR TMP TLC BAU`) or `AGC_SET`
  (`UNI SP1 SP2 DCD DGS FIL GAS COR HVC EUM FUM FSR OFS SC1 PRE ERA DCB BAL DCS DCC LNG FMT EVA LOC SAV RES`).
- `args` allowed only for `AGC_SET`, and only ASCII alphanumerics and `. , + - :`.
- `BAU` is read-only on purpose: a new baud rate would cut the PC off.
- `SAV` gets no ENQ (it only acknowledges). A set with no reply returns "".
- Fails with "The gauge controller in Settings is an XGS-600" if `gauge_type` is not AGC-100; the trait default
  says "No AGC-100 gauge controller is connected".

### Demo AGC-100 (`demo.rs::DemoAgc`)

Simulates an FRG-700 on an AGC-100: unit starts at 4 (hPa, factory); `PR1` returns the simulated chamber pressure
in the current unit (status 1 under 5e-9 mbar); `SPS` from two switching functions (mode 0 off, 1 on, 2 = channel 1
with low/high thresholds and hysteresis); `SP1/SP2` reject high < 1.1 × low; `COR` 0.1–10; plain parameters
(`DCD FIL GAS ERA DCB BAL DCS DCC LNG FMT EVA LOC`) with range limits; `DGS` etc. are refused (an FRG-700 has
none); `SAV,0` restores factory values. Fixed replies: `TID` `FRG70x`, `AYT` `AGC-100,AGC100,DEMO-0001,1.00,1.0`,
`ERR` `0000`, `RHR` `1234`, `TMP` `31`, `TLC` `0`, `BAU` `4`. Numbers are formatted `1.2340E-03` (`agc_exp`).

---

## XGS-600 (chamber gauge, alternative)

`xgs_read_all`: write `#000F\r` (address 00, command 0F = read all gauges), read until `\r` (800 ms). Reply
`>p1,p2,...`. Non-numbers (e.g. `NOCBL`, `OPLDN`) → None. The chamber is entry `gauge_index` (1-based), multiplied
by `gauge_unit.to_mbar()` — the app does **not** ask the XGS-600 its unit; the setting must match.

---

## RGC-100 (foreline gauge)

Transmit-only RS-232, 9600 8N1. `ForelineReader` starts a std thread that owns the port, splits incoming bytes on
CR/LF (lines capped at 128 bytes) and stores the newest line, its time and its parsed value.

`read_foreline`:
- No line yet → error "nothing received yet (check its RS-232 cable, and that it has the RS-232 option...)".
- Newest line older than 5 s (`FORELINE_STALE`) → error "readings stopped arriving".
- Line that is not a reading → error (and the line is logged once).
- The first good line is logged once with its parsed value, so the format can be checked on site.

`parse_rgc_line` (format undocumented, so tolerant):
- Contains `ATM` → 1013.25 mbar.
- No digit → `Ok(None)` (over range / dashes).
- First number, with exponent as `E-2`, `E+02`, `E2`, or a bare `-2` right after the digits (`1.2-2` = 1.2e-2).
- A leading `-` on the number → error (negative reading).
- Unit word after it: `MTORR MT MTOR MICRON MICRONS MIC U` → mTorr; `TORR TOR T`; `MBAR MB HPA`; `PA`; `KPA`; `BAR`;
  otherwise `foreline_unit`.

Dropping `RealHardware` stops and joins the thread so the port is free for the next open.

---

## Valves

`RealHardware::set_valve(valve, open)`:

| Drive | Action |
|---|---|
| `None` | Error "not fitted (Settings)" |
| `Stage` | `link.request(59, <open or close text trimmed>, 5 s)` through SemiServer |
| `TurboVent` | Write window 125 = `1` (vent by command), then 122 = `0` (open) / `1` (closed) |

On success the position is recorded (known); on any error the valve becomes **unknown** and the error says
"(position now unknown)". No position feedback exists.

---

## Demo simulator (`hardware/demo.rs`)

`DemoHardware::tick` advances on wall time (dt clamped to 1 s):

- Chamber `log10(p)` relaxes toward a target: vent open → atmosphere (τ 6 s); gate open (or none fitted) + turbo
  > 80 % + exhaust pumped → 1e-7 (τ 40 s); roughing valve + scroll → 1.2e-2 (τ 12 s); gate + exhaust pumped
  (stopped turbo) → 1.6e-2 (τ 20 s); otherwise slow leak-up (τ 600 s). Reported clamped 5e-9..1013.
- Foreline follows the scroll pump (TriScroll floor 9.3e-3 mbar), rises to 2e-2 with a spinning turbo, shares the
  chamber pressure when unpumped and open; reported 1.3e-3..1013 (None when no foreline gauge configured).
- "Exhaust pumped" = scroll on and (backing open or no backing valve fitted).
- Turbo speed: target 100 % (30 % if exhaust not pumped), τ 10 s (40 s with `turbo_soft_start`), 12 s spin-down.
  Temperature 25 + 30 × speed fraction (τ 40 s) — so at most 55 °C, below the 85 °C trip.
- Valves that are not fitted refuse to switch. `soft_start_completed` is never set in demo, and
  `Settings::soft_start_due` ignores the first-run rule in demo mode.

# Vacuum Control — code documentation

Repo: `Semiprobe/VacuumSystemwithlargepump`, branch `agilent-aachen`.
Documents the code as it is on disk (2026-12-14), uncommitted changes included.

| File | Contents |
|---|---|
| `README.md` (this file) | Purpose, build, architecture, SemiServer link, configuration, flows in brief, quirks |
| [`devices.md`](devices.md) | Every device link and its wire protocol (Agilent turbo, AGC-100, XGS-600, RGC-100, stage valves) |
| [`interlocks.md`](interlocks.md) | Safety interlocks, pump-down / vent sequences, emergency stop, exactly as coded |
| [`backend.md`](backend.md) | Per-file reference for the Rust backend (`VacuumControl-rs/src-tauri/src`) |
| [`frontend.md`](frontend.md) | Per-file reference for the web front end (`VacuumControl-rs/src`) |
| [`legacy-vbnet.md`](legacy-vbnet.md) | The older VB.NET app (`VacuumControl/`) for a Pfeiffer HiPace 1200 rig |

The nested folder `VacuumPfeiffer/` is a **separate git repo** (`Semiprobe/VaccumPfeifer`) and has its own
`VacuumPfeiffer/docs/code/README.md`. It is untracked in this repo.

---

## 1. Purpose

The repo holds two Windows desktop apps that pump down and vent a turbo-pumped vacuum chamber on a
SemiProbe wafer prober:

| App | Folder | Rig | Status |
|---|---|---|---|
| **Vacuum Control** (current) | `VacuumControl-rs/` | Agilent parts, laid out like the RWTH Aachen SA-8 VP rig: TV 1001 Navigator / TwisTorr turbo, TriScroll 600 scroll pump (switched by hand), FRG-700 gauge on an AGC-100 (or XGS-600), 531 thermocouple foreline gauge on an RGC-100, pneumatic valves on the stage controller's outputs | Demo-tested only. `hardware/real.rs` starts with "NOT YET TESTED ON HARDWARE". |
| Legacy VB.NET app | `VacuumControl/` + `VacuumControl.sln` | Pfeiffer HiPace 1200 turbo on a TC 1200, Duo 35 backing pump, TPG 366 MaxiGauge | Placeholder parameter numbers; see `legacy-vbnet.md`. |

Vacuum Control shows chamber / foreline pressure and turbo speed, current and temperature; lets the operator
switch each pump and valve by hand (always through the interlocks); runs automatic pump-down and vent sequences;
draws an animated system diagram and live trend plots; writes an optional CSV log; and has a working copy of the
AGC-100 front panel. Valves wired to the stage controller (Galil `SB3`/`CB3` etc.) are switched by sending PILOT's
Prober Interface command 59 through SemiServer.

## 2. Build and run

Tech stack: Tauri v2, Rust 2021 backend (tokio, serialport 4, serde, chrono, anyhow, async-trait, dirs), vanilla JS
front end bundled by Vite 5 (`@tauri-apps/api` v2, `@tauri-apps/plugin-dialog`).

```powershell
cd VacuumControl-rs
npm install
npx tauri dev        # dev; Vite serves the front end on http://localhost:1431 (strictPort)
npx tauri build      # release exe: src-tauri\target\release\VacuumControl.exe (+ bundles, targets "all")
cd src-tauri; cargo test            # protocol, interlock and demo unit tests
cargo test -- --ignored             # two ~2 min real-time simulator pump-down/vent runs
```

- `tauri.conf.json`: product "Vacuum Control", binary `VacuumControl`, identifier `com.semiprobe.vacuum-control`,
  window 980x790 (min 700x640), title "Vacuum System Control", `csp: null`.
- `Cargo.toml` release profile: `panic = "abort"`, LTO, `opt-level = "s"`, stripped.
- `capabilities/default.json`: core defaults, window close / set-theme / maximize, `dialog:default`.
- There is **no installer** in this repo. The suite's PILOT installer Commands.ini (outside this repo,
  `PILOTv2.0\PILOT2 Installer\Setup\Payload\Resources\Commands.ini`) has a `[SPVacPump]` section with
  `EXEName = VacuumControl.exe`, which SemiServer needs before it accepts the app.
- The legacy VB.NET app builds with Visual Studio 2022 / .NET 8 SDK (`VacuumControl.sln`).

## 3. Architecture

```
 WebView (src/*.js)                         Rust backend (src-tauri/src)
 ───────────────────                        ─────────────────────────────────────────────
 main.js  ── invoke(...) ───────────────▶  commands.rs  ──▶ interlock.rs ──▶ Hardware trait
          ◀── events: system-update ────   lib.rs poll loop (250 ms)            │
                       seq-update   ────   sequencer.rs (one tokio task)        ├─ demo.rs (simulator)
                       seq-error    ────                                        └─ real.rs ─┬─ serial ports
                       app-log      ────   semiserver.rs (std threads) ◀────────────────────┘ (stage valves,
 agc-panel.js ── invoke('agc_command') ─▶  commands.rs ──▶ Hardware::agc                       PI cmd 59)
```

**Processes / threads**

| Runs on | What |
|---|---|
| Tauri main thread | Window, command dispatch |
| tokio task `run_poll_loop` (`lib.rs`) | Every tick: read chamber, foreline, turbo, outputs → compute interlock checklist → over-temperature trip → CSV row → emit `system-update`; then sleeps 250 ms |
| tokio task per sequence (`commands::start`) | Pump-down or vent; at most one at a time (`Sequencer::try_begin`) |
| `spawn_blocking` | Every blocking serial transaction in `real.rs` |
| std thread `ForelineReader` | Owns the RGC-100 port, keeps the newest line (real hardware only) |
| std threads in `semiserver.rs` | `keep_alive` (reconnect every 5 s) and `reader_loop` (one per connection) |

**Shared state** (`commands::AppState`, managed by Tauri): `settings: Mutex<Settings>`,
`system: Mutex<SystemState>`, `hw: Mutex<Arc<dyn Hardware>>` (swapped when settings change), `seq: Arc<Sequencer>`,
`csv: Arc<CsvLogger>`, `link: semiserver::Link`, `log: LogFn` (emits `app-log`).

**Hardware abstraction.** `hardware::Hardware` (async trait) has `read_chamber`, `read_foreline`, `read_turbo`,
`outputs`, `set_valve`, `set_turbo`, `set_scroll`, `agc`. `DemoHardware` simulates the rig; `RealHardware` talks to
the devices. Control logic never knows which one is in use.

**Every pump/valve change goes through `interlock.rs`** (`interlock::set_valve/set_turbo/set_scroll`), from the
manual buttons and from the sequences alike. The only bypass is the emergency stop's `safe_outputs`, which only
closes valves and stops the turbo.

### Tauri commands (front end → backend)

| Command | Args | Returns | Notes |
|---|---|---|---|
| `get_settings` | – | `Settings` | |
| `save_settings` | `settings` | `()` / error text | Refused while a sequence runs, or (real hw) while the turbo is powered or ≥ `turbo_stopped_pct`. Validates, re-opens hardware, saves JSON, re-opens CSV session. |
| `list_serial_ports` | – | `string[]` | `serialport::available_ports` |
| `get_system` | – | `SystemState` | Registered; the front end does not call it (it listens to `system-update`). |
| `set_valve` | `name` (`roughing`/`backing`/`gate`/`vent`), `open` | `()` / error | Refused while a sequence runs. Interlocked. |
| `set_turbo` | `on` | `()` / error | Refused while a sequence runs. Start interlocked. |
| `set_scroll` | `on` | `()` / error | Refused while a sequence runs **unless** the scroll is hand-switched (operator confirms during a sequence). Stop interlocked. |
| `start_pump_down` / `start_vent` | – | `()` / error | Spawns the sequence; error if one is already running. |
| `emergency_stop` | – | `()` | Always allowed. |
| `agc_command` | `mnemonic`, `args?` | reply text | AGC-100 screen. Allowlist and argument check, see `devices.md`. |

### Events (backend → front end)

| Event | Payload | When |
|---|---|---|
| `system-update` | `SystemState` (see `backend.md`) | Every poll tick (~250 ms + read time) |
| `seq-update` | `{state, title, progress (0..1), message}` | Every sequencer `publish` |
| `seq-error` | string | A sequence failed (then E-stop runs) or over-temperature trip |
| `app-log` | `{text, error}` | Backend log lines (SemiServer, turbo mode switch, RGC first line, ...) |

## 4. SemiServer integration

Module `src-tauri/src/semiserver.rs`. Only used for valves whose drive is **Stage**.

| Item | Value |
|---|---|
| Registered client name | `SPVacPump` (the old Aachen vacuum app's name, so existing Commands.ini files already have `[SPVacPump]`) |
| Address | `127.0.0.1:<semiserver_port>` (setting, default **42424**); connect timeout 3 s |
| Handshake | The bare name `SPVacPump` written on connect |
| Packet | `!` + empty id + `!` + byte length + `!` + message, i.e. `!!<len>!<message>` |
| Message | `<Type> <Sender...> <Number> [data]`; the number is the first all-digit token, so multi-word senders ("Prober Interface") parse |
| Sent | `Command SPVacPump 59 <valve open/close text>` — PI command 59 = raw stage-controller command (e.g. `SB3`, `CB3` on a Galil; `.out 3=1` on a Milara per the settings comment) |
| Reply awaited | `Response <sender> 59 <data>`; timeout 5 s (`VALVE_REPLY_TIMEOUT`). A reply containing `Error!` is a failure. |
| Commands received | Every incoming `Command` is answered `Response SPVacPump <number> <sender> Error! 9999 No Such Command!` |
| Notifications | `9998` (SemiServer closing) → link stopped, no more retries. Others ignored. |
| When connected | Started by `RealHardware::open` only if not in demo mode **and** some valve uses Stage; stopped otherwise. Reconnect every 5 s while wanted. |

Details that matter:
- Only one request per command number may be outstanding (`pending` map keyed by number). A second valve command
  while one waits fails with "command 59 is still waiting for its reply".
- Replies carry no request id. After a timeout the link remembers it is "owed" a reply for that number and **drops**
  the next reply for it (logged "Late reply ... ignored") so it cannot be taken as the answer to a later request.
- If SemiServer closes the socket within 3 s without sending anything but Responses, the app assumes the name was
  refused (no `[SPVacPump]` section in Commands.ini), logs that, and stops retrying.
- A failed or unanswered valve command marks that valve's position **unknown** (see `interlocks.md`).
- The UI shows a `SEMISERVER` / `NO SEMISERVER` badge only when stage valves are in use on real hardware.

## 5. Configuration and files

| What | Where |
|---|---|
| Settings | `%LOCALAPPDATA%\SemiProbe\VacuumControl\settings.json` (pretty JSON, `#[serde(default)]` so missing keys take defaults; an unreadable file silently gives all defaults) |
| CSV log | `<csv_log_dir>\<yyyyMMdd_HHmmss>.csv`, new file per app start and per settings save; blank dir (the default) = no CSV |
| Theme | WebView `localStorage['vacuum-theme']` (`light`/`dark`) |
| Event log | In the window only (last 500 lines); not written to disk |

CSV columns: `timestamp, chamber_mbar, foreline_mbar, turbo_speed_pct, turbo_current_a, turbo_temp_c, turbo_state,
scroll, roughing, backing, gate, vent, sequence_running` — one row per poll tick, flushed every row; pressures as
`%.6e`, empty when no reading; booleans 1/0.

### Settings fields (`settings.rs`, defaults = Aachen rig)

| Field | Default | Meaning |
|---|---|---|
| `demo_mode` | `true` | Simulator. A fresh install never drives hardware. |
| `turbo_port`, `turbo_baud`, `turbo_address` | `COM3`, 9600, 0 | Agilent turbo controller; address 0 on RS-232 |
| `turbo_nominal_hz` | 0 | Full speed in Hz; 0 = read window 120 once |
| `turbo_soft_start` | false | Soft start on every start |
| `turbo_first_soft_start_done` | false | Set by the app when the pump's first (soft) run reached full speed |
| `scroll_control` | `Manual` | `Manual` (operator confirms) or `Serial` (Agilent protocol) |
| `scroll_port`, `scroll_baud`, `scroll_address` | "", 9600, 0 | Serial scroll only |
| `gauge_type` | `Agc100` | or `Xgs600` |
| `gauge_port`, `gauge_baud` | `COM4`, 115200 | AGC-100 USB default is 115200 (`BAU 4`) |
| `gauge_index`, `gauge_unit` | 1, `Torr` | XGS-600 only: which gauge in the read-all reply; its unit |
| `foreline_gauge` | `Rgc100` | or `None` |
| `foreline_port`, `foreline_baud`, `foreline_unit` | "", 9600, `Mbar` | RGC-100 (unit used when a line names none) |
| `roughing_drive/open/close` | `None`, "", "" | Valve drives: `None`, `Stage`, `TurboVent` (vent only) |
| `backing_drive/open/close` | `Stage`, `SB3`, `CB3` | Galil output 3 |
| `gate_drive/open/close` | `None` | |
| `vent_drive/open/close` | `Stage`, `SB2`, `CB2` | Galil output 2 |
| `semiserver_port` | 42424 | |
| `turbo_start_max_mbar` | 5.0e-2 | Turbo start limit (chamber and foreline) |
| `gate_open_min_speed_pct`, `gate_open_max_mbar` | 90, 0.5 | Gate interlock; also the "speed reached" target in pump-down |
| `turbo_stopped_pct` | 10 | Below this the turbo counts as stopped |
| `turbo_overtemp_c` | 85 | Over-temperature trip |
| `at_vacuum_mbar` | 1.0e-5 | Pump-down complete |
| `vent_complete_mbar`, `vent_hold_s` | 800, 60 | Vent complete, then hold the vent open this long |
| `roughing_timeout_s`, `turbo_accel_timeout_s`, `spindown_timeout_s`, `vent_timeout_s` | 1800, 900, 1800, 300 | 0 = no timeout. Soft start adds 1800 s to the spin-up limit. |
| `csv_log_dir` | "" | CSV off |

`Settings::validate` rejects: a Stage valve without both open and close text; `TurboVent` on any valve but vent;
Serial scroll without a port; an RGC-100 without a port.

## 6. Key flows (summary; full detail in `interlocks.md`)

- **Start-up**: load settings → open hardware (demo, or real ports + SemiServer link). If real hardware fails to
  open, the app runs the simulator and shows the error; `demo_mode` becomes true **in memory only** (not saved).
- **Gauge reading**: poll loop every tick reads chamber (AGC-100 `PR1` scaled by `UNI`, or XGS-600 `#000F`),
  foreline (latest RGC-100 line, stale after 5 s) and turbo (windows 203, 205, 200, 204; 120 once).
- **Pump-down** (no roughing valve — Aachen): close vent → open backing (and gate if fitted) → scroll on (wait for
  operator if hand-switched) → wait chamber **and** foreline ≤ `turbo_start_max_mbar` → start turbo → wait speed ≥
  `gate_open_min_speed_pct` → wait chamber ≤ `at_vacuum_mbar` (no timeout).
- **Pump-down with roughing valve**: bypass roughing then hand over to the gate (needs a gate valve).
- **Vent**: close gate/roughing → stop turbo, wait < `turbo_stopped_pct` → close backing (and stop scroll if
  serial) → open vent, wait ≥ `vent_complete_mbar` (or no reading) → hold `vent_hold_s` → close vent.
- **Emergency stop / any sequence error / over-temperature**: abort the sequence; close gate, stop turbo, close
  roughing and vent; **leave scroll and backing valve as they were** so the turbo exhaust stays pumped.

## 7. Known quirks (facts from the code)

1. Real-hardware code has not been run on hardware (comment in `real.rs`, README).
2. Valve positions are never read back. On real hardware every fitted valve starts **Unknown**; interlocks that need
   a known position refuse until the app has commanded that valve. A failed/unanswered command makes it Unknown again.
3. The RGC-100 output text is undocumented; `parse_rgc_line` is deliberately tolerant and the app logs the first line
   it receives so it can be checked on site.
4. Comment mismatch: `hardware/mod.rs` says the Aachen SA-8 VP has "only the gate ("turbo valve") and vent valves",
   but the defaults in `settings.rs` (and its comment) give a **backing** valve (V1, `SB3`/`CB3`) and vent valve
   (V2, `SB2`/`CB2`) and **no gate**. The defaults are what runs.
5. A turbo read error in the poll loop shows the turbo as `Faulted` but does not stop anything by itself; only a
   running sequence (via `check_turbo_safety`) or the over-temperature check acts.
6. The over-temperature trip publishes an "Emergency Stop" sequence state even if no sequence was running, and only
   trips while the controller reports the pump powered.
7. During `save_settings` the hardware is temporarily replaced by a fresh `DemoHardware` for ~400 ms while ports
   are released, so one or two `system-update`s can show simulated values (atmosphere, turbo 0 %).
8. On first sight of a stopped turbo (status 0 or 1) `RealHardware` switches the controller to serial operation and
   writes stop (`000=0`) — a pump waiting on its interlock input (status 1) is thereby stopped.
9. AGC-100 set to volts (`UNI 5`) makes chamber reads fail with an error rather than convert.
10. The nominal turbo frequency is read once (window 120) and cached for the life of the hardware object.
11. Front end defaults to the dark theme unless `localStorage` says light, while `tauri.conf.json` sets the window
    theme `Light` (JS then calls `setTheme`).
12. The trend plot shows chamber pressure, speed and temperature, not the foreline pressure.
13. The Settings dialog closes on a save error; the edits are lost (the error is logged).
14. The root `README.md` still describes the legacy VB app and its layout as `VacuumControl/VacuumControl/...`;
    the actual project is `VacuumControl/` at the repo root.
15. Working tree: `README.md` modified, `VacuumControl-rs/README.md`, `VacuumPfeiffer/` and two PDFs untracked.

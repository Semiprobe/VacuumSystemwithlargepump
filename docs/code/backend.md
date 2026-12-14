# Backend per-file reference (`VacuumControl-rs/src-tauri/`)

Protocol detail is in `devices.md`; interlock and sequence behaviour in `interlocks.md`. This file lists what each
file holds and what each function does.

## Project files

| File | Purpose |
|---|---|
| `Cargo.toml` | Crate `vacuum-control`, lib `vacuum_control_lib` (staticlib/cdylib/rlib), bin `vacuum-control`. Release profile size-optimised, `panic = "abort"`. |
| `build.rs` | `tauri_build::build()` |
| `tauri.conf.json` | Window, bundle, dev URL `http://localhost:1431`, `frontendDist ../dist` |
| `capabilities/default.json` | Permissions for window `main` |
| `gen/`, `icons/`, `target/`, `Cargo.lock` | Generated / binary; not documented |

## `src/main.rs`

`main()` calls `vacuum_control_lib::run()`. In release builds `windows_subsystem = "windows"` hides the console.

## `src/lib.rs`

Module wiring, app setup and the poll loop.

- **`run()`** — builds the Tauri app with the dialog plugin. `setup`:
  1. `Settings::load()`.
  2. Creates `log: LogFn` that emits `app-log {text, error}`.
  3. `semiserver::Link::new(log)`.
  4. `commands::open_hardware(...)`; on error: `demo_mode = true` (in memory), `link.stop()`, `DemoHardware`, and
     `last_error` = "Could not open the hardware: ... Running in demo mode."
  5. `Sequencer::new()`, `CsvLogger::new()` + `open_session(csv_log_dir)` (error ignored).
  6. `app.manage(AppState {...})`.
  7. Spawns `run_poll_loop`.
  8. `seq.set_listener` → emits `seq-update {state (Debug name), title, progress, message}` for every publish.
  Registers the 11 commands listed in `README.md`.
- **`run_poll_loop(app)`** — forever:
  1. Clone `hw`, `settings`, `seq` out of the state (locks released immediately).
  2. `read_chamber`, `read_foreline`, `read_turbo`, `outputs` (sequentially; on real hardware each read is one or
     more serial transactions).
  3. Over-temperature trip (once per excursion, only while `powered`) → `seq-error` + `seq.emergency_stop`.
  4. If the reading says a soft start completed and settings do not yet record it → set
     `turbo_first_soft_start_done`, save settings, log it.
  5. Fill `SystemState`: errors set the value to None and `last_error`; turbo error sets `Faulted`. Builds
     `Snapshot` → `interlock::status`; `sequence_running`; `demo_mode`; `layout` (which valves fitted, scroll manual,
     foreline present); `semiserver` = `Some(link connected)` only when not demo and a Stage valve exists.
  6. `csv.log_row`, emit `system-update`, clear `last_error` (so each error is reported once per tick it occurs).
  7. Sleep 250 ms.

## `src/state.rs`

Types sent to the UI.

- `enum TurboState { Stopped, Accelerating, AtSpeed, Decelerating, Faulted }` (default Stopped).
- `enum SeqState { Idle, PumpDown, AtVacuum, Vent, Vented, Stopped }`.
- `struct SystemState` — `chamber_mbar: Option<f64>`, `foreline_mbar: Option<f64>`, `turbo_speed_pct`,
  `turbo_current_a`, `turbo_temp_c: Option`, `turbo_state`, `turbo_powered`, `outputs: Outputs`,
  `interlocks: Vec<InterlockStatus>`, `sequence_running`, `demo_mode`, `last_error: Option<String>`,
  `layout: Layout`, `semiserver: Option<bool>`.
- `struct Layout { roughing, backing, gate, vent, scroll_manual, foreline }` — what the UI should show.

## `src/settings.rs`

Persisted configuration (fields and defaults in `README.md` §5).

- `enum PressureUnit { Torr (default), Mbar, Pascal, MilliTorr }`; `to_mbar()` multiplier.
- `enum GaugeType { Agc100 (default), Xgs600 }`.
- `enum ForelineGauge { None, Rgc100 (default) }`.
- `enum ScrollControl { Manual (default), Serial }`.
- `enum ValveDrive { None (default), Stage, TurboVent }`.
- `struct Settings` — `#[serde(default)]`; `Default` = Aachen rig, `demo_mode: true`.
- `settings_path()` — `dirs::data_local_dir()/SemiProbe/VacuumControl/settings.json` (falls back to `.`).
- `valve(v) -> (drive, open_text, close_text)`; `fitted(v)`; `has_foreline()`; `uses_stage_valves()`.
- `soft_start_due()` — `turbo_soft_start || (!demo_mode && !turbo_first_soft_start_done)`.
- `turbo_spinup_timeout_s()` — `turbo_accel_timeout_s + 1800` when a soft start is due and the timeout is non-zero.
- `validate()` — see `README.md` §5.
- `load()` — read + parse; any failure → defaults (no error shown).
- `save()` — create dir, write pretty JSON; errors ignored.

## `src/commands.rs`

Tauri command surface and `AppState`.

- `struct AppState` — see `README.md` §3.
  - `snapshot()` — clone of current `hw` and `settings`.
  - `manual()` — `snapshot()` unless a sequence runs (then error).
- `open_hardware(set, link, log)` — demo: stop link, `DemoHardware::new`; else `RealHardware::open`.
- `get_settings`, `list_serial_ports`, `get_system` — straightforward.
- `save_settings(settings)` — refuse if sequence running; `validate`; on real hardware read the turbo and refuse if
  powered or speed ≥ `turbo_stopped_pct`; swap in a `DemoHardware`, sleep 400 ms (lets the poll loop drop the old
  ports); `open_hardware(new)`; on failure try the old real settings ("previous settings are still in use"), else
  demo ("Running in demo mode (simulated)"); `save()` whichever settings end up active; store them and the hardware;
  `csv.open_session`. A failed reopen still returns `Err` to the UI after saving.
- `set_valve(name, open)` — map name → `Valve`, `manual()`, `interlock::set_valve`.
- `set_turbo(on)` — `manual()`, `interlock::set_turbo`.
- `set_scroll(on)` — `manual()`, but if a sequence runs and the scroll is Manual, allowed anyway (operator
  confirmation); `interlock::set_scroll`.
- `AGC_READ`, `AGC_SET` — allowlists; `agc_command(mnemonic, args)` — validation then `hw.agc`.
- `start(run, ...)` — `seq.try_begin()` or error; spawn the sequence; on `Err` other than "Sequence stopped":
  emit `seq-error` and `seq.emergency_stop(hw, set, msg)`. The sequence uses the `hw`/`settings` captured at start.
- `start_pump_down`, `start_vent`, `emergency_stop` — wrappers.

## `src/interlock.rs`

See `interlocks.md` for the rules.

- `enum Action { TurboStart, GateOpen, RoughingOpen, VentOpen, BackingOpen, BackingClose, ScrollStop }`.
- `struct Snapshot { chamber_mbar, foreline_mbar, speed_pct, turbo_powered, out }`; `Snapshot::read(hw)` (chamber
  and turbo errors propagate; foreline error → None); `turbo_turning(set)`.
- `struct InterlockStatus { rule: String, ok: bool }`.
- `fmt_mbar` — `0.05 mbar` / `5e-3 mbar` style text.
- `must_be_closed`, `must_be_open` — unknown-position aware checks.
- `check(action, snap, set) -> Result<(), String>` — the rules.
- `valve_action(valve, open)` — which `Action` (if any) guards a valve change.
- `status(snap, set)` — the four-row checklist.
- `guard(hw, set, action)` — fresh snapshot + check.
- `set_valve`, `set_turbo` (guard only on start), `set_scroll` (guard only on stop) — the guarded outputs.
- Tests: pressure/foreline/scroll/backing/gate/spin-down/unknown-position rules; simulator refuses the turbo at
  atmosphere; two `#[ignore]` real-time simulator runs (full bypass rig, Aachen rig with a simulated operator).

## `src/sequencer.rs`

- `on_gauges(set)`, `fmt(mbar)` — message text helpers.
- `roughed(hw, set, target)` — chamber ≤ target and (if configured) foreline ≤ target; foreline error = Err.
- `struct SeqUpdate { state, title, progress, message }` (default Idle / "Ready for operation").
- `struct Sequencer` — `abort_flag`, `running` (atomics), `updates: watch::Sender<SeqUpdate>` (latest value),
  `listener` (called on every publish, because the watch channel keeps only the latest).
- `RunGuard` — clears `running` on drop.
- `new()`, `set_listener()`, `is_running()`, `try_begin()` (CAS false→true and clear abort), `abort()`,
  `publish()`.
- `pump_down(hw, set)` → `pump_down_bypass` or `pump_down_through_turbo`; `pump_to_base`; `scroll_on`;
  `close_if_fitted`; `vent`; `emergency_stop(hw, set, reason)`; `safe_outputs`; `check_abort` (Err
  "Sequence stopped"); `sleep_or_abort` (100 ms slices); `check_turbo_safety` (over-temp or Faulted → Err);
  `wait_until(timeout_s, state, title, lo, hi, timeout_msg, cond)` — polls `cond` every 500 ms, moves the progress
  bar from `lo` toward `hi` by elapsed/timeout, appends "(N s)" to the message; when `timeout_s == 0` progress and
  message do not move.

## `src/csv_log.rs`

- `CsvLogger { inner: Mutex<Option<CsvWriter>> }`.
- `open_session(dir)` — closes any open file; blank dir → no logging; creates dir; file `<yyyyMMdd_HHmmss>.csv`
  opened in append mode; writes the header (even when appending to an existing file of the same name).
- `log_row(state)` — one line per call, flush each row; no-op without a session; write errors ignored.
- `current_path()` — unused (`#[allow(dead_code)]`).

## `src/semiserver.rs`

See `README.md` §4 for behaviour.

- `CLIENT = "SPVacPump"`, `RETRY = 5 s`, `CONNECT_TIMEOUT = 3 s`, `NOTE_SERVER_CLOSE = 9998`,
  `NO_SUCH_COMMAND = "Error! 9999 No Such Command!"`.
- `type LogFn = Arc<dyn Fn(String, bool) + Send + Sync>`.
- `Link` (clone = shared `Inner`): `new(log)`, `is_connected()`, `start(port)` (connects now, starts the single
  `keep_alive` thread once; a port change closes the old connection), `stop()`, `request(number, data, timeout)`,
  private `write`, `connect` (handshake, spawns `reader_loop`), `close` (clears pending and owed), `keep_alive`,
  `reader_loop` (decodes packets, detects a refused name, closes on bad packet), `dispatch`.
- `encode_packet(msg)` → `!!<len>!<msg>`; `decode_packet(buf)` → first complete packet or None (needs more bytes);
  `parse_message(text)` → `Message { kind, sender, number, data }`.
- Tests: multi-word sender parse; partial packet waits.

## `src/hardware/mod.rs`

- ASCII plumbing diagram (comment).
- `enum Valve { Roughing, Backing, Gate, Vent }`, `ALL`, `label()`.
- `struct TurboReading { speed_pct, current_a, temp_c, state, powered, soft_start_completed }`.
- `struct Outputs { scroll_on, roughing, backing, gate, vent, unknown: ValveFlags }`; `is_open`, `is_unknown`,
  `set_valve` (records position and clears unknown).
- `struct ValveFlags` with `get` / `set`.
- `trait Hardware` — see `README.md` §3; default `agc()` errors.

## `src/hardware/real.rs`

- Constants: `PI_CONTROLLER_COMMAND = 59`, `VALVE_REPLY_TIMEOUT = 5 s`, `STX ETX ACK WIN_DISABLED`,
  `FORELINE_STALE = 5 s`.
- `open_raw`, `open_port` (port wrapped in `Arc<Mutex<..>>`), `blocking` (spawn_blocking wrapper).
- Agilent: `agilent_frame`, `agilent_transact`, `agilent_write_raw`, `agilent_write`, `agilent_read_num`,
  `agilent_start_stop`, `agilent_soft_start`.
- AGC-100: `read_line` (CR ignored, LF ends), `agc_query`, `agc_exchange`, `agc_unit_factor`, `agc_read`.
- XGS-600: `xgs_read_all`.
- RGC-100: `parse_rgc_line`, `Latest`, `ForelineReader { start, Drop }`.
- `struct RealHardware` — settings copy, ports, cached nominal Hz, AGC factor + generation, foreline reader,
  link, log, `out` (outputs), flags `serial_checked`, `remote_warned`, `first_done`, `soft_pending`.
  - `open(set, link, log)` — validate; open turbo, gauge, scroll (Serial), foreline reader; start/stop the link;
    mark every fitted valve unknown. Any open failure aborts the whole open (earlier ports are dropped).
  - `take_serial_control(status)`, `soft_start_reason()`, `turbo_num(window)`, `record`, `lose`.
  - `Hardware` impl: `read_chamber`, `agc`, `read_foreline`, `read_turbo`, `outputs`, `set_valve`, `set_turbo`,
    `set_scroll` (details in `devices.md`).
- Tests: START and SOFT-START frames match the manual; RGC parser formats; soft-start timeout extension; first run
  is a soft start (not in demo).

## `src/hardware/demo.rs`

- `DemoInner` (pressures in log10, speed, temperature, outputs, `fitted[4]`, soft start, AGC).
- `DemoHardware::new(set)`, `tick()`; `Hardware` impl (each call ticks first).
- `DemoAgc` with `new`, `to_unit`, `from_unit` (volt uses the FRG-700 law `(log10 p + 11.33)/1.667`),
  `update_relays`, `command`; `AGC_UNIT_MBAR`, `AGC_PLAIN`; `agc_exp` formatter.
- Tests: exponent format; units, setpoints, refusals, factory reset.

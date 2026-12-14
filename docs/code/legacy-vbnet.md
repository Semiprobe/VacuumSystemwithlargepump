# Legacy VB.NET app (`VacuumControl/`)

Windows Forms app for a Pfeiffer rig: HiPace 1200 turbo on a **TC 1200** drive, **Duo 35** rotary-vane backing
pump, **TPG 366 MaxiGauge** gauge controller. No SemiServer link, no settings file, no CSV log. The root
`README.md` describes it (its layout section shows `VacuumControl/VacuumControl/`, but the project is
`VacuumControl/` at the repo root).

## Build and run

`VacuumControl.sln` → `VacuumControl/VacuumControl.vbproj`: SDK-style, `net8.0-windows`, WinForms,
`Option Strict On`, startup object `VacuumControl.Program`, NuGet `System.IO.Ports 8.0.0`.
`dotnet build` / F5 in Visual Studio 2022. Output under `bin/` (gitignored). No installer.

## Architecture

- UI thread: `MainForm` with a WinForms `Timer` polling the hardware every 500 ms **on the UI thread** (serial reads
  block the UI for their duration).
- Background: `PumpSequencer` runs one pump-down or vent as a `Task` with a `CancellationTokenSource`.
- Hardware behind `IVacuumHardware`; `RealHardware` (TPG 366 + TC 1200) or `DemoHardware`. The app starts in demo
  mode.

## Files

### `Program.vb`
`Main()` (STA): visual styles, `Application.Run(New MainForm())`.

### `MainForm.vb`
UI built in code (`BuildUi`, no designer file). Groups: pressures (IG, PG), turbo (speed Hz/%, current, state),
status boxes (V1, V2, V3, Duo 35), automation (state label, Pump down, Vent, Abort, crossover pressure text box),
log, connection (Demo checkbox, TPG 366 port default `COM3`, TC 1200 port default `COM4`, Connect).

| Member | What it does |
|---|---|
| `New()` | Build UI, `EnterDemoMode()`, start 500 ms poll timer |
| `EnterDemoMode()` | `ReplaceHardware(New DemoHardware())`, sets the backing pump on |
| `OnDemoToggle` | Ticking Demo enters demo mode (unticking does nothing until Connect) |
| `OnConnectClick` | Demo ticked → demo; else `New RealHardware(tpgPort, tcPort)`; on exception logs and falls back to demo |
| `ReplaceHardware(newHw)` | Unhooks the old sequencer, creates a new `PumpSequencer` on the new hardware, disposes the old hardware. A sequence still running on the old sequencer is not stopped first. |
| `OnPumpdownClick` | Parses the crossover text box (invariant culture, > 0) into `CrossoverPressureMbar`, starts pump-down |
| `OnVentClick`, `OnAbortClick` | Start vent / `Abort()` |
| `OnSeqState`, `FormatStateName`, `OnSeqLog`, `AppendLog` | Marshal sequencer events to the UI; log lines `HH:mm:ss  msg` |
| `OnPollTick` | Reads IG, PG, turbo; updates labels; valve/pump boxes from the last commanded states; exceptions swallowed |
| `SetPressureLabel`, `SetValveLabel`, `SetPumpLabel` | Formatting |
| `OnFormClosing` | Stop timer, abort a running sequence, dispose hardware |

### `PumpSequencer.vb`

`SeqState`: Idle, PumpDownInit, PumpDownRoughing, PumpDownCrossover, PumpDownTurbo, AtVacuum, VentInit,
VentTurboSpindown, VentOpening, VentComplete, Aborted. Properties: `CrossoverPressureMbar` 0.1,
`AtVacuumPressureMbar` 1e-5, `TurboSpindownThresholdPct` 10, `VentCompletePressureMbar` 800. Events `StateChanged`,
`LogMessage`.

**Pump-down** (`RunPumpdown`):
1. Close V3, V2, V1; turbo off; backing pump on; 1.5 s.
2. Open V1 (roughing); wait Pirani (PG) OK and ≤ crossover; 10 min timeout.
3. Close V1, 1 s; open V2 (foreline), 0.5 s.
4. Turbo on; wait `AtSpeed` (≥ 95 %); Faulted → error; 15 min timeout.
5. Wait ion gauge (IG) OK and ≤ 1e-5 mbar; **no timeout**.
6. State AtVacuum.

**Vent** (`RunVent`): turbo off; wait speed ≤ 10 % (30 min); close V2; open V3; wait PG over range or ≥ 800 mbar
(5 min); close V3; VentComplete.

**Abort**: cancel the task, then turbo off, V1, V2, V3 closed (each in its own Try); backing pump left running;
state Aborted. Any sequence exception other than cancellation calls `Abort()`.

Interlocks are only the order of the sequence steps; there are no manual pump/valve buttons and no separate
interlock checks.

### `VacuumHardware.vb`

- `GaugeStatus` (0 Ok … 6 IdentificationError, 9 Disconnected), `GaugeReading`, `TurboState`, `TurboStatus`
  (`SpeedPercent` = 100 × SpeedHz / NominalSpeedHz; nominal default 630 Hz).
- `IVacuumHardware`: read IG / PG / turbo; set turbo, backing pump, V1–V3; get valve and pump states; `IsDemo`.
- **`Tpg366Driver`** — 9600 8N1, 800 ms timeouts. `ReadChannel(n)`: `PRn\r\n` → line containing ACK → send ENQ →
  `status,pressure`. Any failure → `Disconnected`. `SetRelay(n, closed)`: sends `SPS,n,0|1\r\n`, true if an ACK line
  comes back (the comment says to check the mnemonic against the firmware).
- **`Tc1200Driver`** — Pfeiffer Vacuum Protocol, 9600 8N1, address 1, lines end CR. Telegram
  `addr(3) action(2) param(3) len(2) data checksum(3) CR`; read = action `00` with data `=?`; write = action `10`;
  checksum = sum of ASCII codes mod 256 as 3 digits. `ParseResponse` takes `len` from chars 8–9 and the data from
  char 10. Helpers: `SetPumpingStation` (P:010 `111111`/`000000`), `SetVentValve` (P:012), `ReadActualSpeedHz`
  (P:309), `ReadNominalSpeedHz` (P:315, 0 → 630), `ReadDriveCurrentA` (P:310 / 100), `ReadErrorCode` (P:346).
- **`RealHardware`** — IG = TPG channel 1, PG = channel 2; turbo state from error code (≠ "" and ≠ "000000" →
  Faulted), ≥ 95 % AtSpeed, < 5 % and not commanded Stopped, commanded → Accelerating, else Decelerating. Valves:
  V1 = TPG relay 1; **V2 = TC 1200 P:788** and **backing pump = P:025** — both marked placeholders in the code;
  V3 = P:012. Return values of relay/parameter writes are ignored; states shown are the last commanded ones.
- **`DemoHardware`** — log-scale exponential approach (`ExpApproachLog`): vent → 1013 (τ 8 s); V1 + backing → 5e-2
  (τ 20 s); V2 + backing + turbo > 90 % → 1e-8 (τ 60 s); else slow rise. Foreline 2e-2 / 0.8 with turbo / 1013 with
  the backing pump off. Turbo ramps to 630 Hz (τ 12 s) only if foreline < 5 mbar. IG reports over range above
  1e-2 mbar; PG under range below 1e-4; ±2 % noise.

## Known quirks

- Placeholder TC 1200 parameter numbers (P:788 for V2, P:025 for the backing pump); the README warns to verify them.
- `TC1200Driver.WriteParameter` returns True for any reply line (it does not check the echoed value), and callers
  ignore the result anyway.
- Poll-timer serial I/O runs on the UI thread.
- Switching hardware while a sequence runs leaves that sequence running on disposed hardware.

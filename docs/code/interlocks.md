# Safety interlocks, sequences and emergency stop (VacuumControl-rs)

Code: `VacuumControl-rs/src-tauri/src/interlock.rs`, `sequencer.rs`, `lib.rs` (poll loop), `commands.rs`.

## Plumbing the code assumes (`hardware/mod.rs`)

```
chamber ──[gate valve]── turbo ──[backing valve]──┐
   │                                              ├── scroll pump
   └──────────────[roughing valve]────────────────┘
   └──[vent valve]── N2 / air
```

Every valve is optional (`*_drive = None` = not fitted). Aachen defaults: backing (V1) and vent (V2) fitted, no gate,
no roughing valve — the chamber is roughed **through the stopped turbo**.

## How interlocks are enforced

- The only functions that change a pump or valve are `interlock::set_valve`, `set_turbo`, `set_scroll`. Manual
  buttons (`commands.rs`) and both sequences call them.
- For a guarded action they first take a **fresh** `Snapshot::read` (chamber, foreline, turbo, outputs) and run
  `check`. If refused, the hardware is not touched and the reason is returned (shown red in the event log).
- `Snapshot::read` fails if the chamber gauge or the turbo cannot be read, which also refuses the action. A foreline
  read error only becomes "no reading" (it blocks only a turbo start).
- Only the risky direction is guarded. Unguarded (always allowed): turbo stop, scroll start, closing gate / roughing
  / vent.
- Manual commands are also refused entirely while a sequence runs ("press Emergency Stop to take manual control"),
  except confirming a hand-switched scroll pump.
- The poll loop computes the same checks every tick (`interlock::status`) for the on-screen checklist; the buttons
  get a "blocked" style from it but still send the request, so the backend's reason is logged.

"Turbo turning" below means `powered || speed_pct >= turbo_stopped_pct`.

### Rules (`check`)

| Action | Allowed only when |
|---|---|
| **TurboStart** | scroll on; backing valve known open (if fitted); vent valve known closed (or not fitted); chamber reading ≤ `turbo_start_max_mbar` (no reading = refused); if a foreline gauge is configured, foreline reading ≤ `turbo_start_max_mbar` (no reading = refused) |
| **GateOpen** | vent known closed; roughing known closed; then: if **no roughing valve** and the turbo is not turning → allowed at any pressure; otherwise turbo powered and speed ≥ `gate_open_min_speed_pct` and chamber ≤ `gate_open_max_mbar` |
| **RoughingOpen** | gate known closed |
| **VentOpen** | gate known closed; turbo not turning |
| **BackingOpen** | not (turbo turning and scroll off) |
| **BackingClose**, **ScrollStop** | turbo not turning |

"Known closed/open" (`must_be_closed`, `must_be_open`): a valve whose position is **unknown** refuses with
"<valve> position is unknown: close/open it first". A valve that is not fitted reads as closed and known.

Positions become unknown on real hardware at start-up (every fitted valve) and after a failed or unanswered valve
command. Commanding the valve successfully makes it known again. The UI offers CLOSE first for an unknown valve.

### On-screen checklist (`status`)

Four rows, always in this order (the UI ties buttons to positions 0–3):

0. Start turbo: only at ≤ X mbar (chamber and foreline), scroll on, backing open
1. Open gate: ... — or, when no gate is fitted, a fixed row "Gate: none fitted, the turbo is open to the chamber"
   (always ALLOWED)
2. Stop scroll / close backing: only with the turbo below N %
3. Vent: only with the gate closed and the turbo below N %

## Automatic monitoring outside the interlocks

| Check | Where | Effect |
|---|---|---|
| Over-temperature: `turbo_temp_c >= turbo_overtemp_c` while the controller reports the pump powered | Poll loop, every tick | Once per excursion: emit `seq-error`, run `emergency_stop`. Re-arms when temperature drops below the limit. |
| Over-temperature or `TurboState::Faulted` | `check_turbo_safety` inside the spin-up wait and the base-pressure wait of pump-down | Sequence error → emergency stop |
| Read errors | Poll loop | Shown/logged; turbo shown Faulted; **no** automatic action |

## Pump-down

Started by `start_pump_down` → `Sequencer::pump_down`. Runs as one tokio task; `RunGuard` clears the running flag
however it ends. Every wait polls every 500 ms and checks the abort flag; timeouts of 0 mean none.
If a roughing valve is fitted, a gate valve is required ("A roughing valve needs a gate valve...").

### A. Without a roughing valve (`pump_down_through_turbo`, Aachen)

| Step | Action | Waits / fails |
|---|---|---|
| 1/7 Initial State | Close vent (if fitted) | 1 s |
| 2/7 Opening the Pumping Path | Open backing (if fitted), open gate (if fitted) | 1 s |
| 3/7 Scroll Pump | Serial: start scroll (a scroll start has no interlock), 2 s. Manual: if not already on, ask "Switch ON the scroll pump at the pump, then press its CONFIRM ON button here" and wait **with no timeout** | |
| 4/7 Roughing Chamber | — | Until chamber ≤ `turbo_start_max_mbar` **and** (if configured) foreline ≤ same; foreline read error = failure; `roughing_timeout_s` |
| 5/7 Starting Turbo Pump | `set_turbo(true)` (interlocked) | 1 s |
| 6/7 Waiting for Speed | — | speed ≥ `gate_open_min_speed_pct`; `turbo_spinup_timeout_s()`; turbo safety checked |
| 7/7 Pumping to Base Pressure | — | chamber ≤ `at_vacuum_mbar`; **no timeout**; turbo safety checked |
| Done | state `AtVacuum`, "Pumpdown Complete" | |

### B. With roughing and gate valves (`pump_down_bypass`)

1. Close gate, vent (if fitted), roughing; open backing (if fitted); 1 s.
2. Scroll on (as above).
3. Open roughing; wait chamber (and foreline) ≤ `turbo_start_max_mbar`, `roughing_timeout_s`.
4. Start turbo; 1 s.
5. Wait speed ≥ `gate_open_min_speed_pct` **and** chamber ≤ `gate_open_max_mbar`, spin-up timeout, turbo safety.
6. Close roughing, 0.5 s, open gate (interlocked).
7. Wait for base pressure (no timeout).

## Vent (`Sequencer::vent`)

Requires a vent valve ("No vent valve is set up — vent the chamber by hand...").

| Step | Action | Waits |
|---|---|---|
| Closing Gate | Close gate and roughing (if fitted) | 1 s |
| Stopping Turbo | `set_turbo(false)` | speed < `turbo_stopped_pct`; `spindown_timeout_s` |
| Serial scroll: Stopping Scroll | Close backing (if fitted), stop scroll (interlocked) | 1 s |
| Manual scroll: Turbo Stopped | Close backing (if fitted); message that the scroll may be switched off by hand or left running | 1 s |
| Opening Vent | Open vent (interlocked) | chamber ≥ `vent_complete_mbar` **or no reading** (over range counts as vented); `vent_timeout_s` |
| Reaching Atmosphere | — | Hold vent open `vent_hold_s` (default 60 s) |
| Done | Close vent; state `Vented` | |

## Emergency stop (`Sequencer::emergency_stop`)

Triggered by the EMERGENCY STOP button, any sequence error (except the user-stop marker "Sequence stopped"), and the
over-temperature trip.

1. Set the abort flag (a running sequence ends at its next check).
2. `safe_outputs` — **direct hardware calls, no interlock check**: close gate (if fitted), stop turbo, close roughing
   and vent (if fitted). Failures are collected, not fatal.
3. Wait up to 3 s for the sequence task to finish (it could have been mid-command), then run `safe_outputs` again.
4. Publish state `Stopped`, title "Emergency Stop", message listing what was done, or
   "NOT EVERYTHING WAS MADE SAFE: ..." with the failures.

The **scroll pump and backing valve are deliberately left as they were** so the spinning turbo's exhaust stays
pumped.

## Settings changes as a safety point

`save_settings` refuses while a sequence runs, and on real hardware while the turbo is powered or still at/above
`turbo_stopped_pct`, "so the app cannot lose control of it". If opening the new hardware fails it re-opens the
previous real hardware; if that fails too it falls back to demo mode.

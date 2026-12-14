# Front-end per-file reference (`VacuumControl-rs/`)

Vanilla JS ES modules bundled by Vite. No framework. All safety decisions are made by the backend; the front end
only displays `system-update` and sends requests.

## `index.html`

Empty `<div id="app">`, loads `/src/main.css` and `/src/main.js`.

## `vite.config.js`, `package.json`

Dev server port 1431 (`strictPort`), env prefixes `VITE_`, `TAURI_`. Scripts: `dev` (`vite --port 1431`), `build`,
`tauri`.

## `src/main.js`

Builds the whole page as one template string, then wires events.

Layout: header (title, `SEMISERVER` badge, `DEMO MODE`/`HARDWARE` badge, theme button, **◉ AGC-100**,
**⚙ Settings**); System Status panel (chamber, foreline (hidden without a foreline gauge), speed, temperature, turbo
state) + Sequence Progress; Components & Controls (scroll, turbo, roughing, backing, gate, vent rows: status dot,
state text, button) + START PUMPDOWN / VENT CHAMBER / EMERGENCY STOP; System Diagram (`schematic.js`); Trends
(`trend.js`); Event Log; Safety Interlocks list.

| Function / handler | What it does |
|---|---|
| `log(message, isError)` | Appends a timestamped line to the event log; keeps the last 500; red when `isError` |
| `fmtPressure(v)` | `x.xx mbar` at ≥ 1, else exponential with 2 decimals; `— mbar` for null |
| `TURBO_STATE` | Display names (`Decelerating` → "Spinning down", `Faulted` → "FAULT") |
| `setButton(id, on, onText, offText, onClass, offClass)` | Sets a button's text and colour class |
| `setComponent(id, active, text)` | Status dot + state text |
| `listen('system-update')` | Updates readings, trend, schematic; hides valve rows not fitted (`layout`); valve state "Unknown"/"Open"/"Closed"; button labels (an unknown valve offers CLOSE); adds class `blocked` from the interlock rows (indexes 0 turbo start, 1 gate, 2 scroll stop/backing close, 3 vent); the roughing button's `blocked` is computed locally (`!roughing && gate`); disables all manual and sequence buttons while `sequence_running` (except the scroll button in manual-scroll mode); redraws the interlock list; badges; logs `last_error` once per distinct message |
| `listen('seq-update')` | Progress title/bar/message; logs on each new title (special lines for Stopped, AtVacuum, Vented) |
| `listen('seq-error')`, `listen('app-log')` | Log lines |
| `command(cmd, args, doneText)` | `invoke`, log success text or the error |
| Button handlers | scroll → `set_scroll {on}` ("CONFIRM ON/OFF" when hand-switched); turbo → `set_turbo`; valves → `set_valve {name, open}` (an unknown valve is sent `open:false`); pump-down / vent / E-stop commands |
| `FIELDS` | Settings dialog definition: `[key, label, type]`, `['h', heading]` for sections. Types: `demo`, `yesno`, `firstrun`, `unit`, `scroll`, `foreline`, `gauge`, `drive`, `drivevent`, `port` (input with datalist of `list_serial_ports`), `num`, `text` |
| `applyTheme(theme)` | Sets `data-theme` on `<html>`, button text, and the native window theme; stored in `localStorage['vacuum-theme']`; default `dark` |
| `openSettings()` | Loads settings + port list, builds the dialog from `FIELDS`, on Save converts types (`num` → `Number`, booleans from `"true"`), calls `save_settings`, logs, and closes (also on error) |
| start-up IIFE | Logs "System initialized", demo/hardware line, and on hardware the reminder that valve positions are not read back |

In the dialog the `semiserver_port` field sits under the Valves heading, and the roughing valve is listed last.

## `src/schematic.js`

`createSchematic(host)` builds an SVG diagram (after SemiProbe's "Vacuum Setup 3.pptx", slide 1): chamber with
gauge, vent valve **V2** with N₂ inlet, turbo (side view) under the chamber, optional gate valve, backing valve
**V1** on the turbo exhaust, optional roughing line, scroll pump with exhaust arrow.

- Helpers: `el` (SVG element), `text`, `pNorm(p)` (0 at ≤ 1e-7 mbar, 1 at atmosphere, log scale), `fmtP`, `pipe`
  (path with a moving-dash "flow" overlay), `valve`.
- Animation (`requestAnimationFrame` `frame`): turbo rotor speed ∝ `turbo_speed_pct`; scroll spiral turns while
  on; flow dashes move faster at higher pressure; gas "molecules" in the chamber (3–60, by pressure) bounce around.
- Returned API: `update(sys)` — chamber colour blue (vacuum) → amber (atmosphere), molecule count, valves green/red
  (class `open`/`unknown`), hides unfitted valves, lights the pipes gas can flow through, turbo frame green when
  powered or red when Faulted, speed text; `step(u)` — shows the current sequence step title.

## `src/trend.js`

`createTrend(host)` — canvas plot with three stacked charts on one time axis: chamber pressure (log scale snapped to
decades), turbo speed (0–100 %), turbo temperature.

- Range buttons 1 min / 5 min (default) / 15 min / 1 h / All; Pause (data keeps recording) / Live; Clear.
- Keeps 4 h of samples (`MAX_AGE_MS`), trimmed in chunks.
- Hover shows a crosshair across all charts and a tooltip with values.
- Redraws on resize (`ResizeObserver`) and theme change (`MutationObserver` on `data-theme`).
- API: `push(sys)` called on every `system-update`.
- Helpers: `lowerBound`, `decadeTicks`, `niceTicks`, `fmtTime`.

## `src/agc-panel.js`

`openAgcPanel({ log })` — modal replica of the AGC-100 front panel (Agilent manual TQNA96E1 ch. 4–5). Only one at a
time (`#agc-overlay`).

- **Display**: top line = bar graph / pressure-trend (per `DCB`) in measurement mode, or the menu text; setpoint
  relay marks 1/2 (`SPS`); gear (parameter mode); keylock (`LOC`); unit marks (`UNI`); flags for calibration factor
  (`COR` ≠ 1), degas (`DGS`), error (status ≥ 3 except 4); value formatted per `FMT` and `DCD` (`lcdValue`,
  `lcdExp` short exponent like `5.00-4`), or status text (`UR`, `OR`, `Err`, `OFF`, `noSEn`, `noid`, `FrG Er`;
  UR/OR show the value when `EVA = 1`).
- **Keys**: ⚙ (Enter) enters parameter mode / opens a group / edits an item / saves; ∨ ∧ (arrow keys, hold 1 s for
  auto-repeat every 120 ms) move or change the value; `<` entries go back; Esc or a click outside closes. Arrows on
  the reading screen flash "PRESS ⚙ FOR MENU".
- **Menu** (`buildMenu(gauge)`): SETPOINT (SP1/SP2 channel, low, high); SENSOR (DEGAS, FILTER, GAS, COR, HV-CTRL,
  EMISSION, FILAMENT, DIGITS — each probed and hidden if the controller refuses it); SENSOR-CONTROL (only for gauge
  ids starting `IMG`); GENERAL (UNIT, BAUD USB read-only, RNG-EXT, ERR-RELAY, BARGRAPH, BACKLIGHT, SCREENSAVE,
  CONTRAST, DEFAULT, LANGUAGE, FORMAT, END VAL, KEYLOCK); TEST (gauge, hours, temperature, firmware, serial no,
  Torr lock — read-only); DATA LOGGER and SETUP flash "USB STICK ONLY". With Torr lock on, Torr and micron are not
  offered as units.
- **Start-up** (`start`): `TID`, `AYT`, build menu, `probe` the optional items, read the parameters; shows gauge,
  serial and firmware.
- **Loop** (every 1 s while open and not saving): `PR1`, `SPS`; every 5th pass re-reads `UNI LOC DCB FMT DCD EVA`
  (+ `DGS`, `COR` if available) so changes made at the unit's own keys appear; keeps up to 6000 readings for the
  trend bar.
- **Save** (`save(it, v)`): builds the argument string (SPn keeps the other two fields; thresholds as `1.0000E-03`
  via `fmtSci`; COR with 3 decimals); skips unchanged values; sends it, then `SAV,1` (keep after power-off), reads it
  back and logs "AGC-100: <item> set to <value>". DEFAULT YES sends `SAV,0` and re-reads everything. A refusal
  flashes "INVALID VALUE" and logs the error.
- Other helpers: `stepLog` (threshold steps 1.0–9.9 per decade), `valueOf`, `showValue`, `optionsFor`, `flash`,
  `drawBar`, `render`, `unitCode`.

## `src/main.css`

Suite palette, dark theme on `:root`, light theme on `:root[data-theme="light"]`. Sections: header, panels, status
tiles, control rows (solid buttons; `.blocked` = an interlock would refuse but the button stays clickable to log
why), sequence progress, interlock chips, event log, trends, schematic (`.sx-*`), settings dialog, narrow-window
stacking, AGC-100 panel (`.agc-*`).

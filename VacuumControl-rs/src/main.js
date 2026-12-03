/**
 * Vacuum System Control — Agilent turbo + scroll pump, valves on the stage
 * controller (through SemiServer) or the turbo controller.
 *
 * Only the valves the rig has are shown (Settings > Valves). A hand-switched
 * scroll pump's button confirms what the operator did at the pump.
 *
 * Layout follows the vacuum_control_gui.html mock-up: status, manual controls
 * and sequence progress across the top, the event log along the bottom.
 *
 * All the safety logic lives in the Rust backend (src-tauri/src/interlock.rs):
 * every button asks the backend, which checks the interlocks against a fresh
 * reading and refuses with the reason (shown red in the log) when not allowed.
 * The buttons show what the backend reports, never a local guess.
 */

import { invoke } from '@tauri-apps/api/core';
import { listen } from '@tauri-apps/api/event';
import { getCurrentWindow } from '@tauri-apps/api/window';
import { createTrend } from './trend.js';
import { createSchematic } from './schematic.js';
import { openAgcPanel } from './agc-panel.js';

const root = document.getElementById('app');
root.className = 'container';
root.innerHTML = `
  <div class="header">
    <h1>Vacuum System Control</h1>
    <p>Agilent Turbo + Scroll Pump</p>
    <div class="header__side">
      <span class="mode-badge" id="server-badge" style="display:none"></span>
      <span class="mode-badge" id="mode-badge">—</span>
      <button class="header-btn" id="btn-theme" title="Switch light / dark">&#9680; Light</button>
      <button class="header-btn" id="btn-agc" title="The AGC-100 gauge controller's front panel, worked from the PC">◉ AGC-100</button>
      <button class="header-btn" id="btn-settings" title="Settings">⚙ Settings</button>
    </div>
  </div>

  <div class="main-content">
    <!-- LEFT: readings + sequence progress -->
    <div class="panel">
      <h2>System Status</h2>
      <div class="status-grid">
        <div class="status-item"><span class="status-label">Chamber Pressure</span>
          <span class="status-value pressure" id="pressure">— mbar</span></div>
        <div class="status-item" id="foreline-item"><span class="status-label">Foreline Pressure</span>
          <span class="status-value pressure" id="foreline">— mbar</span></div>
        <div class="status-item"><span class="status-label">Turbo Speed</span>
          <span class="status-value speed" id="speed">0 %</span></div>
        <div class="status-item"><span class="status-label">Turbo Temperature</span>
          <span class="status-value temp" id="temp">— °C</span></div>
        <div class="status-item" id="turbo-state-item"><span class="status-label">Turbo State</span>
          <span class="status-value small" id="turbo-state">Stopped</span></div>
      </div>

      <h3 class="section-title">Sequence Progress</h3>
      <div class="sequence-title" id="sequence-title">Idle</div>
      <div class="progress-bar"><div class="progress-fill" id="progress-bar"></div><span class="progress-text" id="progress-text">0%</span></div>
      <div class="sequence-status" id="sequence-status">Ready for operation</div>
    </div>

    <!-- CENTRE: each component's state light + its manual button, then automatic control -->
    <div class="panel">
      <h2>Components &amp; Controls</h2>
      ${[['scroll', 'Scroll Pump', 'start', 'START'], ['turbo', 'Turbo Pump', 'start', 'START'],
         ['roughing', 'Roughing Valve', 'open', 'OPEN'], ['backing', 'Backing Valve', 'open', 'OPEN'],
         ['gate', 'Gate Valve', 'open', 'OPEN'], ['vent', 'Vent Valve', 'open', 'OPEN']]
        .map(([id, label, cls, text]) => `<div class="control-row" id="${id}-row">
          <div class="status-dot" id="${id}-dot"></div><label>${label}</label>
          <span class="state" id="comp-${id}"></span>
          <button class="control-button ${cls}" id="${id}-btn">${text}</button></div>`).join('')}

      <h3 class="section-title">Automatic Control</h3>
      <div class="auto-row">
        <button class="control-button auto" id="btn-pumpdown">START PUMPDOWN</button>
        <button class="control-button auto" id="btn-vent">VENT CHAMBER</button>
      </div>
      <button class="control-button emergency" id="btn-estop">⚠ EMERGENCY STOP</button>
    </div>

    <!-- MIDDLE: animated system diagram | live trend plot -->
    <div class="panel schematic-panel" id="schematic"></div>
    <div class="panel trend-panel" id="trend"></div>

    <!-- BOTTOM LEFT: Event Log -->
    <div class="log-container">
      <h2>Event Log <button class="log-clear" id="btn-clear">Clear</button></h2>
      <div id="log"></div>
    </div>

    <!-- BOTTOM RIGHT: interlocks -->
    <div class="panel interlock-panel">
      <h2>Safety Interlocks</h2>
      <ul class="interlocks" id="interlock-list"></ul>
    </div>
  </div>
`;

const $ = (id) => document.getElementById(id);
let sys = null;   // latest system-update from the backend
const trend = createTrend($('trend'));
const schematic = createSchematic($('schematic'));

// ── Log ─────────────────────────────────────────────────────────────────────
function log(message, isError = false) {
  const logDiv = $('log');
  const entry = document.createElement('div');
  entry.className = isError ? 'log-entry error' : 'log-entry';
  const ts = document.createElement('span');
  ts.className = 'timestamp';
  ts.textContent = `[${new Date().toLocaleTimeString()}]`;
  entry.append(ts, message);
  logDiv.appendChild(entry);
  while (logDiv.childElementCount > 500) logDiv.removeChild(logDiv.firstChild);
  logDiv.scrollTop = logDiv.scrollHeight;
}
$('btn-clear').addEventListener('click', () => { $('log').innerHTML = ''; });

// ── Display ─────────────────────────────────────────────────────────────────
function fmtPressure(v) {
  if (v == null || !isFinite(v)) return '— mbar';
  return v >= 1 ? `${v.toFixed(2)} mbar` : `${v.toExponential(2)} mbar`;
}

const TURBO_STATE = {
  Stopped: 'Stopped', Accelerating: 'Accelerating', AtSpeed: 'At speed',
  Decelerating: 'Spinning down', Faulted: 'FAULT',
};

function setButton(id, on, onText, offText, onClass, offClass) {
  const b = $(id);
  b.textContent = on ? onText : offText;
  b.className = `control-button ${on ? onClass : offClass}`;
  return b;
}

function setComponent(id, active, text) {
  $(`${id}-dot`).className = 'status-dot' + (active ? ' active' : '');
  $(`comp-${id}`).textContent = text;
}

let lastError = null;
listen('system-update', (ev) => {
  sys = ev.payload;
  trend.push(sys);
  schematic.update(sys);
  const o = sys.outputs;

  $('pressure').textContent = fmtPressure(sys.chamber_mbar);
  // Foreline gauge (RGC-100), when the rig has one; the turbo state then
  // takes the whole last row of the grid.
  const hasForeline = !!sys.layout?.foreline;
  $('foreline-item').style.display = hasForeline ? '' : 'none';
  $('turbo-state-item').style.gridColumn = hasForeline ? 'span 2' : '';
  $('foreline').textContent = fmtPressure(sys.foreline_mbar);
  $('speed').textContent = `${Math.round(sys.turbo_speed_pct)} %`;
  $('temp').textContent = sys.turbo_temp_c == null ? '— °C' : `${sys.turbo_temp_c.toFixed(1)} °C`;
  const ts = $('turbo-state');
  ts.textContent = TURBO_STATE[sys.turbo_state] ?? sys.turbo_state;
  ts.className = 'status-value small' + (sys.turbo_state === 'Faulted' ? ' fault' : '');

  const lay = sys.layout ?? {};
  const manualScroll = !!lay.scroll_manual;
  setComponent('scroll', o.scroll_on, o.scroll_on ? (manualScroll ? 'On (by hand)' : 'Running') : 'Off');
  for (const v of ['roughing', 'backing', 'gate', 'vent']) $(`${v}-row`).style.display = lay[v] === false ? 'none' : '';
  setComponent('turbo', sys.turbo_powered, sys.turbo_powered ? 'Running' : (sys.turbo_speed_pct >= 1 ? 'Spinning down' : 'Off'));
  const unk = o.unknown ?? {};
  for (const v of ['roughing', 'backing', 'gate', 'vent']) {
    setComponent(v, !unk[v] && o[v], unk[v] ? 'Unknown' : o[v] ? 'Open' : 'Closed');
  }

  // Manual buttons: what each would do, and whether an interlock blocks it now.
  const allowed = (i) => sys.interlocks[i]?.ok !== false;
  if (manualScroll) {
    setButton('scroll-btn', o.scroll_on, 'CONFIRM OFF', 'CONFIRM ON', 'stop', 'start')
      .classList.toggle('blocked', o.scroll_on && !allowed(2));
    $('scroll-btn').title = 'The scroll pump is switched at the pump. Press after switching it.';
  } else {
    setButton('scroll-btn', o.scroll_on, 'STOP', 'START', 'stop', 'start')
      .classList.toggle('blocked', o.scroll_on && !allowed(2));
    $('scroll-btn').title = '';
  }
  setButton('turbo-btn', sys.turbo_powered, 'STOP', 'START', 'stop', 'start')
    .classList.toggle('blocked', !sys.turbo_powered && !allowed(0));
  // An unknown valve offers CLOSE first: the safe way to find out.
  setButton('roughing-btn', o.roughing || unk.roughing, 'CLOSE', 'OPEN', 'close', 'open')
    .classList.toggle('blocked', !o.roughing && o.gate);
  setButton('backing-btn', o.backing || unk.backing, 'CLOSE', 'OPEN', 'close', 'open')
    .classList.toggle('blocked', o.backing && !allowed(2));
  setButton('gate-btn', o.gate || unk.gate, 'CLOSE', 'OPEN', 'close', 'open')
    .classList.toggle('blocked', !o.gate && !allowed(1));
  setButton('vent-btn', o.vent || unk.vent, 'CLOSE', 'OPEN', 'close', 'open')
    .classList.toggle('blocked', !o.vent && !allowed(3));

  // A sequence is driving the rig: manual controls and new sequences are off.
  const running = sys.sequence_running;
  for (const id of ['scroll-btn', 'turbo-btn', 'roughing-btn', 'backing-btn', 'gate-btn', 'vent-btn',
                    'btn-pumpdown', 'btn-vent']) {
    $(id).disabled = running;
  }
  // A sequence may be waiting for the operator to confirm the scroll pump.
  if (manualScroll) $('scroll-btn').disabled = false;

  $('interlock-list').innerHTML = '';
  for (const il of sys.interlocks) {
    const li = document.createElement('li');
    const rule = document.createElement('span');
    rule.textContent = il.rule;
    const chip = document.createElement('span');
    chip.className = `chip ${il.ok ? 'ok' : 'blocked'}`;
    chip.textContent = il.ok ? 'ALLOWED' : 'BLOCKED';
    li.append(rule, chip);
    $('interlock-list').appendChild(li);
  }

  const badge = $('mode-badge');
  badge.textContent = sys.demo_mode ? 'DEMO MODE' : 'HARDWARE';
  badge.className = 'mode-badge' + (sys.demo_mode ? ' mode-badge--demo' : '');
  const sb = $('server-badge');
  if (sys.semiserver == null) {
    sb.style.display = 'none';
  } else {
    sb.style.display = '';
    sb.textContent = sys.semiserver ? 'SEMISERVER' : 'NO SEMISERVER';
    sb.className = 'mode-badge' + (sys.semiserver ? '' : ' mode-badge--demo');
    sb.title = sys.semiserver ? 'Valves are switched through PILOT (command 59)'
                              : 'Valves on the stage controller need PILOT / SemiServer running';
  }

  // Hardware errors repeat every poll while they last; log each one once.
  if (sys.last_error && sys.last_error !== lastError) log(`ERROR: ${sys.last_error}`, true);
  lastError = sys.last_error ?? null;
});

// ── Sequence progress ───────────────────────────────────────────────────────
let lastTitle = null;
listen('seq-update', (ev) => {
  const u = ev.payload;
  schematic.step(u);
  const pct = Math.round((u.progress ?? 0) * 100);
  $('sequence-title').textContent = u.title;
  $('progress-bar').style.width = `${pct}%`;
  $('progress-text').textContent = `${pct}%`;
  $('sequence-status').textContent = u.message;
  if (u.title !== lastTitle) {
    lastTitle = u.title;
    if (u.state === 'Stopped') log(`!!! ${u.title.toUpperCase()}: ${u.message} !!!`, true);
    else if (u.state === 'AtVacuum') log('=== PUMPDOWN SEQUENCE COMPLETE — system at high vacuum ===');
    else if (u.state === 'Vented') log('=== VENT SEQUENCE COMPLETE ===');
    else if (u.state !== 'Idle') log(`${u.title} — ${u.message}`);
  }
});
listen('seq-error', (ev) => log(`ERROR: ${ev.payload}`, true));
listen('app-log', (ev) => log(ev.payload.error ? `ERROR: ${ev.payload.text}` : ev.payload.text, ev.payload.error));

// ── Controls ────────────────────────────────────────────────────────────────
async function command(cmd, args, doneText) {
  try {
    await invoke(cmd, args);
    if (doneText) log(doneText);
  } catch (e) {
    log(`ERROR: ${e}`, true);
  }
}

$('scroll-btn').addEventListener('click', () => {
  const on = !sys?.outputs.scroll_on;
  const manual = sys?.layout?.scroll_manual;
  command('set_scroll', { on }, manual
    ? (on ? 'Scroll pump switched on by hand (confirmed)' : 'Scroll pump switched off by hand (confirmed)')
    : (on ? 'Scroll pump started' : 'Scroll pump stopped'));
});
$('turbo-btn').addEventListener('click', () => {
  const on = !sys?.turbo_powered;
  command('set_turbo', { on }, on ? 'Turbo pump starting…' : 'Turbo pump stopping…');
});
for (const [name, label] of [['roughing', 'Roughing'], ['backing', 'Backing'], ['gate', 'Gate'], ['vent', 'Vent']]) {
  $(`${name}-btn`).addEventListener('click', () => {
    const open = sys?.outputs.unknown?.[name] ? false : !sys?.outputs[name];
    command('set_valve', { name, open }, `${label} valve ${open ? 'opened' : 'closed'}`);
  });
}

$('btn-pumpdown').addEventListener('click', () => {
  log('=== STARTING PUMPDOWN SEQUENCE ===');
  command('start_pump_down');
});
$('btn-vent').addEventListener('click', () => {
  log('=== STARTING VENT SEQUENCE ===');
  command('start_vent');
});
$('btn-estop').addEventListener('click', () => {
  lastTitle = null; // always log the stop, even twice in a row
  command('emergency_stop');
});

// ── Settings ────────────────────────────────────────────────────────────────
const FIELDS = [
  // [key, label, type]   type: text | num | port
  ['h', 'Connection'],
  ['demo_mode', 'Mode', 'demo'],
  ['h', 'Turbo controller (Agilent TV 1001 Navigator / TwisTorr)'],
  ['turbo_port', 'Serial port', 'port'],
  ['turbo_baud', 'Baud rate', 'num'],
  ['turbo_address', 'Address (0 on RS-232)', 'num'],
  ['turbo_nominal_hz', 'Full speed, Hz (0 = read from controller)', 'num'],
  ['turbo_soft_start', 'Soft start every time (~30 min run-up; for a pump that has stood a long time)', 'yesno'],
  ['turbo_first_soft_start_done', 'First run of this pump (always a soft start)', 'firstrun'],
  ['h', 'Scroll pump'],
  ['scroll_control', 'Switched', 'scroll'],
  ['scroll_port', 'Serial port (serial only)', 'port'],
  ['scroll_baud', 'Baud rate', 'num'],
  ['scroll_address', 'Address (0 on RS-232)', 'num'],
  ['h', 'Gauge controller'],
  ['gauge_type', 'Controller', 'gauge'],
  ['gauge_port', 'Serial port', 'port'],
  ['gauge_baud', 'Baud rate', 'num'],
  ['gauge_index', 'XGS-600: chamber gauge (1 = first)', 'num'],
  ['gauge_unit', 'XGS-600: pressure unit', 'unit'],
  ['h', 'Foreline gauge (531 on an RGC-100: the turbo starts only once it reads low enough)'],
  ['foreline_gauge', 'Gauge', 'foreline'],
  ['foreline_port', 'Serial port (RS-232, it only sends)', 'port'],
  ['foreline_baud', 'Baud rate', 'num'],
  ['foreline_unit', 'Unit of a reading that shows none', 'unit'],
  ['h', 'Valves (stage: open / close text sent to the stage controller, e.g. SB3 / CB3)'],
  ['backing_drive', 'Backing valve (turbo to scroll)', 'drive'],
  ['backing_open', 'Backing: open command', 'text'],
  ['backing_close', 'Backing: close command', 'text'],
  ['gate_drive', 'Gate valve (chamber to turbo)', 'drive'],
  ['gate_open', 'Gate: open command', 'text'],
  ['gate_close', 'Gate: close command', 'text'],
  ['vent_drive', 'Vent valve (chamber)', 'drivevent'],
  ['vent_open', 'Vent: open command', 'text'],
  ['vent_close', 'Vent: close command', 'text'],
  ['roughing_drive', 'Roughing valve', 'drive'],
  ['roughing_open', 'Roughing: open command', 'text'],
  ['roughing_close', 'Roughing: close command', 'text'],
  ['semiserver_port', 'SemiServer port', 'num'],
  ['h', 'Interlocks'],
  ['turbo_start_max_mbar', 'Turbo starts at or below (mbar)', 'num'],
  ['gate_open_max_mbar', 'Gate opens at or below (mbar)', 'num'],
  ['gate_open_min_speed_pct', 'Gate opens at turbo speed ≥ (%)', 'num'],
  ['turbo_stopped_pct', 'Turbo counts as stopped below (%)', 'num'],
  ['turbo_overtemp_c', 'Turbo over-temperature trip (°C)', 'num'],
  ['h', 'Sequences'],
  ['at_vacuum_mbar', 'Pumpdown complete at (mbar)', 'num'],
  ['vent_complete_mbar', 'Vent complete at (mbar)', 'num'],
  ['vent_hold_s', 'Then keep venting for (s)', 'num'],
  ['roughing_timeout_s', 'Roughing timeout (s, 0 = none)', 'num'],
  ['turbo_accel_timeout_s', 'Turbo spin-up timeout (s; soft start adds 1800)', 'num'],
  ['spindown_timeout_s', 'Turbo spin-down timeout (s)', 'num'],
  ['vent_timeout_s', 'Vent timeout (s)', 'num'],
  ['h', 'Logging'],
  ['csv_log_dir', 'CSV log folder (blank = off)', 'text'],
];

// ── Light / dark theme (remembered per PC) ─────────────────────────────────
function applyTheme(theme) {
  document.documentElement.dataset.theme = theme;
  $('btn-theme').innerHTML = theme === 'light' ? '&#9680; Dark' : '&#9680; Light';
  getCurrentWindow().setTheme(theme).catch(() => {});
}
let theme = 'dark';
try { if (localStorage.getItem('vacuum-theme') === 'light') theme = 'light'; } catch {}
applyTheme(theme);
$('btn-theme').addEventListener('click', () => {
  theme = theme === 'light' ? 'dark' : 'light';
  applyTheme(theme);
  try { localStorage.setItem('vacuum-theme', theme); } catch {}
});

$('btn-settings').addEventListener('click', openSettings);
$('btn-agc').addEventListener('click', () => openAgcPanel({ log }));
async function openSettings() {
  let s, ports = [];
  try {
    s = await invoke('get_settings');
    ports = await invoke('list_serial_ports');
  } catch (e) { log(`ERROR: ${e}`, true); return; }

  const overlay = document.createElement('div');
  overlay.className = 'dialog-overlay';
  let body = '';
  let open = false;
  for (const [key, label, type] of FIELDS) {
    if (key === 'h') {
      if (open) body += '</div>';
      body += `<h3>${label}</h3><div class="field-grid">`;
      open = true;
      continue;
    }
    let input;
    if (type === 'demo') {
      input = `<select id="f-${key}"><option value="true">Demo (simulated)</option>
               <option value="false">Real hardware</option></select>`;
    } else if (type === 'firstrun') {
      input = `<select id="f-${key}"><option value="false">Not done yet: the next start is a soft start</option>
               <option value="true">Done</option></select>`;
    } else if (type === 'yesno') {
      input = `<select id="f-${key}"><option value="false">Off</option>
               <option value="true">On</option></select>`;
    } else if (type === 'unit') {
      input = `<select id="f-${key}"><option>Torr</option><option value="MilliTorr">mTorr</option><option>Mbar</option><option>Pascal</option></select>`;
    } else if (type === 'scroll') {
      input = `<select id="f-${key}"><option value="Manual">By hand at the pump</option>
               <option value="Serial">Serial (Agilent protocol)</option></select>`;
    } else if (type === 'foreline') {
      input = `<select id="f-${key}"><option value="Rgc100">RGC-100 (RS-232)</option>
               <option value="None">Not fitted / not connected</option></select>`;
    } else if (type === 'gauge') {
      input = `<select id="f-${key}"><option value="Agc100">AGC-100</option>
               <option value="Xgs600">XGS-600</option></select>`;
    } else if (type === 'drive' || type === 'drivevent') {
      input = `<select id="f-${key}"><option value="None">Not fitted</option>
               <option value="Stage">Stage controller output (PILOT cmd 59)</option>
               ${type === 'drivevent' ? '<option value="TurboVent">Turbo controller vent output</option>' : ''}</select>`;
    } else if (type === 'port') {
      input = `<input id="f-${key}" list="port-list" />`;
    } else {
      input = `<input id="f-${key}" ${type === 'num' ? 'type="number" step="any"' : ''} />`;
    }
    body += `<div class="field"><label for="f-${key}">${label}</label>${input}</div>`;
  }
  if (open) body += '</div>';

  overlay.innerHTML = `
    <div class="dialog">
      <div class="header"><h1>Settings</h1></div>
      <div class="dialog__body">${body}
        <datalist id="port-list">${ports.map((p) => `<option value="${p}">`).join('')}</datalist>
      </div>
      <div class="dialog__footer">
        <button class="control-button btn-plain" id="s-cancel">Cancel</button>
        <button class="control-button start" id="s-save">Save</button>
      </div>
    </div>`;
  document.body.appendChild(overlay);

  for (const [key, , type] of FIELDS) {
    if (key === 'h') continue;
    $(`f-${key}`).value = ['demo', 'yesno', 'firstrun'].includes(type) ? String(s[key]) : s[key];
  }

  $('s-cancel').addEventListener('click', () => overlay.remove());
  $('s-save').addEventListener('click', async () => {
    const updated = { ...s };
    for (const [key, , type] of FIELDS) {
      if (key === 'h') continue;
      const v = $(`f-${key}`).value;
      updated[key] = ['demo', 'yesno', 'firstrun'].includes(type) ? v === 'true' : type === 'num' ? Number(v) : v;
    }
    try {
      await invoke('save_settings', { settings: updated });
      log('Settings saved');
      overlay.remove();
    } catch (e) {
      log(`ERROR: ${e}`, true);
      overlay.remove();
    }
  });
}

// ── Start ───────────────────────────────────────────────────────────────────
(async () => {
  try {
    const s = await invoke('get_settings');
    log('System initialized');
    log(s.demo_mode ? 'Demo mode — pumps, valves and gauge are simulated' : 'Connected to hardware');
    if (!s.demo_mode) log('Valve positions are not read back: each valve shows Unknown until the app has switched it.');
    log('Ready for operation');
  } catch (e) {
    log(`ERROR: ${e}`, true);
  }
})();

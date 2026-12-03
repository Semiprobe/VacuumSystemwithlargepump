/**
 * AGC-100 screen: the gauge controller's front panel, worked the same way
 * as the real one (Agilent manual TQNA96E1, ch. 4 and 5).
 *
 *   Display  – measurement value and unit, switching function (setpoint)
 *              relays 1 / 2, parameter-mode and keylock symbols, status
 *              symbols (calibration factor, degas, error), and the top line:
 *              bar graph / trend in measurement mode, parameter in
 *              parameter mode.
 *   Keys     – ⚙ enters parameter mode, confirms a group / parameter, and
 *              saves an edited value; ▼ ▲ choose a group / parameter and
 *              change a value (hold to change continuously). "<" goes back
 *              one level. Keyboard: Enter = ⚙, arrow keys = ▼ ▲, Esc closes.
 *
 * Every value is read from, and every change is sent to, the AGC-100 over
 * its PC link (backend command `agc_command`; simulated in demo mode).
 * A saved change is also written to the controller's memory (SAV,1), as a
 * change made at the front panel is.
 */

import { invoke } from '@tauri-apps/api/core';

// UNI codes; display order on the unit is mbar, hPa, Torr, Pa, micron, volt.
const UNITS = { 0: 'MBAR', 4: 'HPASCAL', 1: 'TORR', 2: 'PASCAL', 3: 'MICRON', 5: 'VOLT' };
const UNIT_ORDER = [0, 4, 1, 2, 3, 5];
const UNIT_LCD = { 0: 'mbar', 1: 'Torr', 2: 'Pa', 3: 'Micron', 4: 'hPa', 5: 'V' };
const STATUS_TEXT = { 1: 'UR', 2: 'OR', 3: 'Err', 4: 'OFF', 5: 'noSEn', 6: 'noid', 7: 'FrG Er' };

const opt = (...labels) => labels.map((l, i) => [String(i), l]);

/**
 * The parameter groups and their parameters, as on the unit. An item:
 *   { label, mn, kind: 'enum' | 'num' | 'sp-ch' | 'sp-l' | 'sp-h' | 'sc' | 'info',
 *     options: [[value, text]], probe: hide when the controller refuses it }
 */
function buildMenu(gauge) {
  const sp = (n) => [
    { label: `SP${n}-CH`, mn: `SP${n}`, kind: 'sp-ch',
      options: [['0', 'DISABLED'], ['1', 'ENABLED'], ['2', '1']] },
    { label: `SP${n}-L`, mn: `SP${n}`, kind: 'sp-l' },
    { label: `SP${n}-H`, mn: `SP${n}`, kind: 'sp-h' },
  ];
  const groups = [
    { name: 'SETPOINT', items: [...sp(1), ...sp(2)] },
    { name: 'SENSOR', items: [
      { label: 'DEGAS', mn: 'DGS', kind: 'enum', options: opt('OFF', 'ON'), probe: true },
      { label: 'FILTER', mn: 'FIL', kind: 'enum', options: opt('OFF', 'FAST', 'NORMAL', 'SLOW'), probe: true },
      { label: 'GAS', mn: 'GAS', kind: 'enum',
        options: opt('N2', 'AR', 'H2', 'HE', 'NE', 'KR', 'XE', 'OTHER'), probe: true },
      { label: 'COR', mn: 'COR', kind: 'num', min: 0.1, max: 10, step: 0.01, dp: 2, probe: true },
      { label: 'HV-CTRL', mn: 'HVC', kind: 'enum', options: opt('OFF', 'ON'), probe: true },
      { label: 'EMISSION', mn: 'EUM', kind: 'enum', options: opt('HAND', 'AUTO'), probe: true },
      { label: 'FILAMENT', mn: 'FUM', kind: 'enum', options: opt('AUTO', 'FIL 1', 'FIL 2'), probe: true },
      { label: 'DIGITS', mn: 'DCD', kind: 'enum', options: opt('AUTO', '1', '2', '3', '4'), probe: true },
    ] },
  ];
  if (/^IMG/i.test(gauge)) {
    groups.push({ name: 'SENSOR-CONTROL', items: [
      { label: 'S-ON', mn: 'SC1', kind: 'sc', field: 0, options: [['0', 'HAND'], ['1', 'HOTSTART']] },
      { label: 'S-OFF', mn: 'SC1', kind: 'sc', field: 1, options: [['0', 'HAND'], ['1', 'SELF']] },
      { label: 'T-OFF', mn: 'SC1', kind: 'sc-t', field: 3 },
    ] });
  }
  groups.push(
    { name: 'GENERAL', items: [
      { label: 'UNIT', mn: 'UNI', kind: 'enum', options: UNIT_ORDER.map((u) => [String(u), UNITS[u]]) },
      { label: 'BAUD USB', mn: 'BAU', kind: 'info',
        options: opt('9600', '19200', '38400', '57600', '115200') },
      { label: 'RNG-EXT', mn: 'PRE', kind: 'enum', options: opt('OFF', 'ON'), probe: true },
      { label: 'ERR-RELAY', mn: 'ERA', kind: 'enum', options: opt('ALL', 'UNIT', 'SEN+UNIT') },
      { label: 'BARGRAPH', mn: 'DCB', kind: 'enum',
        options: opt('OFF', 'FSR', 'FSR HI', 'FSR SP', 'DECADE', 'DEC HI', 'DEC SP',
                     'P(T) 20S', 'P(T) 100S', 'P(T) 10MIN', 'P(T) 100MIN') },
      { label: 'BACKLIGHT', mn: 'BAL', kind: 'num', min: 0, max: 100, step: 10, dp: 0, unit: '%' },
      { label: 'SCREENSAVE', mn: 'DCS', kind: 'enum',
        options: opt('OFF', '10MIN', '30MIN', '1H', '2H', '8H', 'DARK 1MIN') },
      { label: 'CONTRAST', mn: 'DCC', kind: 'num', min: 0, max: 100, step: 5, dp: 0, unit: '%' },
      { label: 'DEFAULT', mn: 'SAV', kind: 'default', options: [['', 'NO'], ['0', 'YES']] },
      { label: 'LANGUAGE', mn: 'LNG', kind: 'enum', options: opt('ENGLISH', 'DEUTSCH', 'FRANCAIS') },
      { label: 'FORMAT', mn: 'FMT', kind: 'enum', options: opt('FLOAT', 'EXP') },
      { label: 'END VAL', mn: 'EVA', kind: 'enum', options: opt('UR/OR', 'VALUE') },
      { label: 'KEYLOCK', mn: 'LOC', kind: 'enum', options: opt('OFF', 'ON') },
    ] },
    { name: 'TEST', items: [
      { label: 'GAUGE', mn: 'TID', kind: 'info' },
      { label: 'HOURS', mn: 'RHR', kind: 'info', unit: 'H' },
      { label: 'TEMP', mn: 'TMP', kind: 'info', unit: 'C' },
      { label: 'FIRMWARE', mn: 'AYT', kind: 'info', field: 3 },
      { label: 'SERIAL NO', mn: 'AYT', kind: 'info', field: 2 },
      { label: 'TORR LOCK', mn: 'TLC', kind: 'info', options: opt('OFF', 'ON') },
    ] },
    { name: 'DATA LOGGER', usbOnly: true, items: [] },
    { name: 'SETUP', usbOnly: true, items: [] },
  );
  return groups;
}

/** "5.00-4" / "9.68E2": the unit's short exponent format. */
function lcdExp(v, digits) {
  if (v == null || !isFinite(v)) return '------';
  if (v === 0) return '0.00';
  let e = Math.floor(Math.log10(Math.abs(v)));
  let m = v / 10 ** e;
  const dp = Math.max(0, digits - 1);
  if (Number(m.toFixed(dp)) >= 10) { m /= 10; e += 1; }
  return `${m.toFixed(dp)}${e < 0 ? e : 'E' + e}`;
}

/** The measurement value as the unit shows it (FMT, DCD). */
function lcdValue(v, fmt, dcd) {
  const digits = Number(dcd) > 0 ? Number(dcd) : 3;
  if (fmt === '0' && Math.abs(v) >= 0.1 && Math.abs(v) < 10000) {
    const intDigits = Math.max(1, Math.floor(Math.log10(Math.abs(v))) + 1);
    return v.toFixed(Math.max(0, digits - intDigits));
  }
  return lcdExp(v, digits);
}

/** Step a threshold one increment on its log scale: 1.0 … 9.9 per decade. */
function stepLog(v, dir) {
  if (!(v > 0)) return dir > 0 ? 1e-9 : v;
  let e = Math.floor(Math.log10(v) + 1e-9);
  let m = Math.round((v / 10 ** e) * 10) / 10 + dir * 0.1;
  if (m >= 9.95) { m = 1.0; e += 1; }
  if (m < 0.95) { m = 9.9; e -= 1; }
  return Number((m * 10 ** e).toPrecision(2));
}

const fmtSci = (v) => {
  const s = v.toExponential(4).toUpperCase();          // 1.0000E-3
  return s.replace(/E([+-])(\d)$/, 'E$10$2');           // 1.0000E-03
};

export function openAgcPanel({ log }) {
  if (document.getElementById('agc-overlay')) return;

  const overlay = document.createElement('div');
  overlay.className = 'dialog-overlay';
  overlay.id = 'agc-overlay';
  overlay.innerHTML = `
    <div class="dialog agc-dialog">
      <div class="header"><h1>AGC-100 Gauge Controller</h1>
        <button class="header-btn" id="agc-close" title="Close (Esc)">✕ Close</button></div>
      <div class="dialog__body">
        <div class="agc-face">
          <div class="agc-face__brand"><span class="agc-led" id="agc-led"></span><b>AGC-100</b></div>
          <div class="agc-lcd" id="agc-lcd">
            <div class="agc-top" id="agc-top"><canvas id="agc-bar" width="300" height="16"></canvas><span id="agc-toptext"></span></div>
            <div class="agc-mid">
              <div class="agc-sp" title="Switching functions (setpoint relays)">
                <span class="agc-sp__sym">⊸</span>
                <span class="agc-sp__n" id="agc-sp1">1</span><span class="agc-sp__n" id="agc-sp2">2</span>
              </div>
              <span class="agc-sym" id="agc-gear" title="Parameter mode">⚙</span>
              <span class="agc-sym" id="agc-lock" title="Keylock"><svg width="11" height="13" viewBox="0 0 11 13" fill="currentColor"><path d="M2.5 5.5V4a3 3 0 0 1 6 0v1.5h-1.6V4a1.4 1.4 0 0 0-2.8 0v1.5z"/><rect x="0.5" y="5.5" width="10" height="7" rx="1"/></svg></span>
              <div class="agc-units" id="agc-units">
                ${['Micron', 'mbar', 'V', 'Torr', 'hPa', 'Pa'].map((u) => `<span data-u="${u}">${u}</span>`).join('')}
              </div>
            </div>
            <div class="agc-bottom">
              <div class="agc-flags">
                <span class="agc-flag" id="agc-cor" title="Calibration factor active">×</span>
                <span class="agc-flag" id="agc-degas" title="Degas active">≈</span>
                <span class="agc-flag agc-flag--err" id="agc-err" title="Error">⚠</span>
              </div>
              <div class="agc-value" id="agc-value">------</div>
            </div>
          </div>
          <div class="agc-keys">
            <span class="agc-usb" title="USB connector">USB</span>
            <button class="agc-key" id="agc-k-gear" title="Parameter mode / confirm / save (Enter)">⚙</button>
            <button class="agc-key" id="agc-k-down" title="Down (↓). Hold to change continuously.">∨</button>
            <button class="agc-key" id="agc-k-up" title="Up (↑). Hold to change continuously.">∧</button>
          </div>
        </div>
        <p class="agc-help">
          <b>⚙</b> parameter mode, confirm, save &nbsp;·&nbsp; <b>∨ ∧</b> choose, change (hold for fast)
          &nbsp;·&nbsp; <b>&lt;</b> one level back
        </p>
        <p class="agc-info" id="agc-info">Connecting…</p>
      </div>
    </div>`;
  document.body.appendChild(overlay);
  const $ = (id) => overlay.querySelector('#' + id);

  // ── State ──────────────────────────────────────────────────────────────
  const st = {
    pr: null, status: null, sps: [false, false],
    p: {},            // mnemonic -> last reply
    gauge: '', ayt: [],
    menu: [], available: new Set(),
    mode: 'measure',  // measure | groups | items | edit
    g: 0, i: 0,
    edit: null,       // value being edited
    flash: null, flashUntil: 0,
    history: [],
    busy: false, closed: false, online: false,
  };

  async function agc(mn, args) {
    return invoke('agc_command', { mnemonic: mn, args: args ?? null });
  }

  // ── Reading ────────────────────────────────────────────────────────────
  async function readParams(list) {
    for (const mn of list) {
      try { st.p[mn] = await agc(mn); } catch { /* not on this gauge */ }
    }
  }

  async function probe() {
    st.available = new Set();
    for (const g of st.menu) {
      for (const it of g.items) {
        if (!it.probe) continue;
        try { st.p[it.mn] = await agc(it.mn); st.available.add(it.mn); } catch { /* hidden */ }
      }
    }
  }

  async function start() {
    try {
      st.gauge = (await agc('TID')).trim();
      st.p.TID = st.gauge;
      st.ayt = (await agc('AYT')).split(',').map((s) => s.trim());
      st.p.AYT = st.ayt.join(',');
      st.menu = buildMenu(st.gauge);
      await probe();
      await readParams(['UNI', 'SP1', 'SP2', 'DCB', 'FMT', 'DCD', 'EVA', 'LOC', 'BAU', 'ERA', 'BAL',
                        'DCS', 'DCC', 'LNG', 'TLC', 'RHR', 'TMP', ...(/^IMG/i.test(st.gauge) ? ['SC1'] : [])]);
      st.online = true;
      $('agc-info').textContent =
        `Gauge ${st.gauge || '?'} · ${st.ayt[0] || 'AGC-100'} serial ${st.ayt[2] || '?'} · firmware ${st.ayt[3] || '?'}`;
    } catch (e) {
      $('agc-info').textContent = `${e}`;
      $('agc-info').classList.add('agc-info--err');
    }
    render();
    loop();
  }

  let tick = 0;
  async function loop() {
    while (!st.closed) {
      if (!st.busy) {
        try {
          const [s, v] = (await agc('PR1')).split(',');
          st.status = Number(s);
          st.pr = Number(v);
          const sps = (await agc('SPS')).split(',');
          st.sps = [sps[0]?.trim() === '1', sps[1]?.trim() === '1'];
          // Settings made at the unit's own keys show up here too.
          if (tick++ % 5 === 0) {
            await readParams(['UNI', 'LOC', 'DCB', 'FMT', 'DCD', 'EVA',
                              ...(st.available.has('DGS') ? ['DGS'] : []),
                              ...(st.available.has('COR') ? ['COR'] : [])]);
          }
          st.history.push(st.pr);
          if (st.history.length > 6000) st.history.shift();
          if (!st.online) { st.online = true; $('agc-info').classList.remove('agc-info--err'); }
        } catch (e) {
          st.online = false;
          st.status = null;
          $('agc-info').textContent = `${e}`;
          $('agc-info').classList.add('agc-info--err');
        }
        render();
      }
      await new Promise((r) => setTimeout(r, 1000));
    }
  }

  // ── Menu helpers ───────────────────────────────────────────────────────
  const groupsShown = () => [...st.menu, { name: '<' }];
  const itemsShown = (g) => [...g.items.filter((it) => !it.probe || st.available.has(it.mn)), { label: '<' }];
  const curGroup = () => groupsShown()[st.g];
  const curItem = () => itemsShown(curGroup())[st.i];

  /** An item's current value, from the last reply. */
  function valueOf(it) {
    const raw = (st.p[it.mn] ?? '').trim();
    const f = raw.split(',').map((s) => s.trim());
    switch (it.kind) {
      case 'sp-ch': return f[0];
      case 'sp-l': return Number(f[1]);
      case 'sp-h': return Number(f[2]);
      case 'sc': return f[it.field];
      case 'sc-t': return Number(f[it.field]);
      case 'num': return Number(f[0]);
      case 'default': return '';
      case 'info': return it.field != null ? f[it.field] : f[0];
      default: return f[0];
    }
  }

  function showValue(it, v) {
    if (it.kind === 'sp-l' || it.kind === 'sp-h' || it.kind === 'sc-t') return isFinite(v) ? lcdExp(v, 3) : '?';
    if (it.kind === 'num') return isFinite(v) ? `${v.toFixed(it.dp)}${it.unit ?? ''}` : '?';
    if (it.options) {
      const o = it.options.find(([k]) => k === String(v));
      if (it.label === 'UNIT' && o) return o[1];
      return o ? o[1] : (v ?? '?');
    }
    return `${v ?? '?'}${v && it.unit ? ' ' + it.unit : ''}`;
  }

  function optionsFor(it) {
    if (it.label === 'UNIT' && st.p.TLC?.trim() === '1') {
      return it.options.filter(([k]) => k !== '1' && k !== '3'); // Torr lock: no Torr / micron
    }
    return it.options;
  }

  function flash(text) {
    st.flash = text;
    st.flashUntil = Date.now() + 1800;
    render();
    setTimeout(render, 1900);
  }

  // ── Keys ───────────────────────────────────────────────────────────────
  async function gear() {
    if (!st.online) return;
    if (st.mode === 'measure') {
      st.mode = 'groups'; st.g = 0;
    } else if (st.mode === 'groups') {
      const g = curGroup();
      if (g.name === '<') { st.mode = 'measure'; }
      else if (g.usbOnly) { flash('USB STICK ONLY'); return; }
      else { st.mode = 'items'; st.i = 0; }
    } else if (st.mode === 'items') {
      const it = curItem();
      if (it.label === '<') { st.mode = 'groups'; st.i = 0; }
      else if (it.kind === 'info') { flash('READ ONLY'); return; }
      else { st.mode = 'edit'; st.edit = valueOf(it); }
    } else if (st.mode === 'edit') {
      await save(curItem(), st.edit);
      st.mode = 'items';
    }
    render();
  }

  function move(dir) {
    if (!st.online) return;
    // As on the unit, the arrows do nothing while it shows the reading.
    if (st.mode === 'measure') { flash('PRESS ⚙ FOR MENU'); return; }
    if (st.mode === 'groups') {
      const n = groupsShown().length;
      st.g = (st.g + (dir > 0 ? n - 1 : 1)) % n;   // ∧ goes up the list
    } else if (st.mode === 'items') {
      const n = itemsShown(curGroup()).length;
      st.i = (st.i + (dir > 0 ? n - 1 : 1)) % n;
    } else if (st.mode === 'edit') {
      const it = curItem();
      if (it.kind === 'sp-l' || it.kind === 'sp-h' || it.kind === 'sc-t') {
        st.edit = stepLog(st.edit, dir);
      } else if (it.kind === 'num') {
        st.edit = Math.min(it.max, Math.max(it.min, Number((st.edit + dir * it.step).toFixed(4))));
      } else {
        const opts = optionsFor(it);
        let k = opts.findIndex(([v]) => v === String(st.edit));
        if (k < 0) k = 0;
        k = Math.min(opts.length - 1, Math.max(0, k + dir));
        st.edit = opts[k][0];
      }
    }
    render();
  }

  /** Send an edited value to the unit and keep it in its memory. */
  async function save(it, v) {
    let args;
    const f = (st.p[it.mn] ?? '').split(',').map((s) => s.trim());
    switch (it.kind) {
      case 'sp-ch': args = `${v},${f[1]},${f[2]}`; break;
      case 'sp-l':  args = `${f[0]},${fmtSci(v)},${f[2]}`; break;
      case 'sp-h':  args = `${f[0]},${f[1]},${fmtSci(v)}`; break;
      case 'sc':    { const g = [...f]; g[it.field] = v; args = g.join(','); break; }
      case 'sc-t':  { const g = [...f]; g[it.field] = fmtSci(v); args = g.join(','); break; }
      case 'num':   args = it.mn === 'COR' ? v.toFixed(3) : String(Math.round(v)); break;
      case 'default':
        if (v !== '0') return;           // NO: nothing to do
        args = '0'; break;
      default: args = String(v);
    }
    if (it.kind !== 'default' && String(valueOf(it)) === String(v)) return;   // unchanged
    st.busy = true;
    try {
      await agc(it.mn, args);
      if (it.kind === 'default') {
        log('AGC-100: factory settings restored');
        await readParams(['UNI', 'SP1', 'SP2', 'DCB', 'FMT', 'DCD', 'EVA', 'LOC', 'ERA', 'BAL', 'DCS', 'DCC', 'LNG',
                          ...st.available]);
      } else {
        await agc('SAV', '1').catch(() => {});   // keep it after a power cut
        st.p[it.mn] = await agc(it.mn);
        log(`AGC-100: ${it.label} set to ${showValue(it, valueOf(it))}`);
      }
    } catch (e) {
      flash('INVALID VALUE');
      log(`AGC-100: ${it.label} not changed (${e})`, true);
    } finally {
      st.busy = false;
    }
  }

  // ── Drawing ────────────────────────────────────────────────────────────
  function unitCode() { return Number((st.p.UNI ?? '0').trim()); }

  function drawBar() {
    const cv = $('agc-bar');
    const ctx = cv.getContext('2d');
    const css = getComputedStyle(overlay);
    const on = css.getPropertyValue('--agc-lit').trim() || '#e8f4ff';
    const off = css.getPropertyValue('--agc-unlit').trim() || '#2a3038';
    ctx.clearRect(0, 0, cv.width, cv.height);
    // Dot-matrix background.
    ctx.fillStyle = off;
    for (let x = 0; x < cv.width; x += 3) for (let y = 0; y < cv.height; y += 3) ctx.fillRect(x, y, 2, 2);
    const mode = Number((st.p.DCB ?? '0').trim());
    if (!mode || st.pr == null || st.status !== 0) return;
    ctx.fillStyle = on;
    const W = cv.width;
    const toMbar = [1, 1.333224, 0.01, 1.333224e-3, 1][unitCode()] ?? 1;
    const logp = Math.log10(Math.max(st.pr * toMbar, 1e-12));
    let frac;
    if (mode <= 3) frac = (logp - Math.log10(5e-9)) / (3 - Math.log10(5e-9));  // full range of an FRG
    else if (mode <= 6) frac = logp - Math.floor(logp);                          // this decade
    if (mode <= 6) {
      const h = mode === 2 || mode === 5 ? cv.height : 8;
      ctx.fillRect(0, (cv.height - h) / 2, Math.max(2, W * Math.min(1, Math.max(0, frac))), h);
      if (mode === 3 || mode === 6) {
        const low = Number((st.p.SP1 ?? '').split(',')[1]) * toMbar;
        if (low > 0) {
          const l = Math.log10(low);
          const f = mode === 3 ? (l - Math.log10(5e-9)) / (3 - Math.log10(5e-9)) : l - Math.floor(logp);
          if (f >= 0 && f <= 1) ctx.fillRect(W * f - 1, 0, 2, cv.height);
        }
      }
      return;
    }
    // Pressure against time: last 100 points, autoscaled.
    const every = { 7: 1, 8: 1, 9: 6, 10: 60 }[mode] ?? 1;
    const pts = st.history.filter((_, k, a) => (a.length - 1 - k) % every === 0).slice(-100)
      .map((v) => Math.log10(Math.max(v, 1e-12)));
    if (pts.length < 2) return;
    const lo = Math.min(...pts), hi = Math.max(...pts), span = Math.max(hi - lo, 0.05);
    pts.forEach((v, k) => {
      const x = W - (pts.length - k) * (W / 100);
      const y = (cv.height - 3) - ((v - lo) / span) * (cv.height - 3);
      ctx.fillRect(x, y, W / 100 + 0.5, 3);
    });
  }

  function render() {
    if (st.closed) return;
    const uni = unitCode();
    // Unit symbols.
    for (const el of $('agc-units').children) el.classList.toggle('on', el.dataset.u === UNIT_LCD[uni]);
    // Relays, parameter mode, keylock, status flags.
    $('agc-sp1').classList.toggle('on', st.sps[0]);
    $('agc-sp2').classList.toggle('on', st.sps[1]);
    $('agc-gear').classList.toggle('on', st.mode !== 'measure');
    $('agc-lock').classList.toggle('on', (st.p.LOC ?? '').trim() === '1');
    const cor = Number((st.p.COR ?? '1').split(',')[0]);
    $('agc-cor').classList.toggle('on', st.available.has('COR') && isFinite(cor) && Math.abs(cor - 1) > 1e-6);
    $('agc-degas').classList.toggle('on', (st.p.DGS ?? '').trim() === '1');
    $('agc-err').classList.toggle('on', st.status != null && st.status >= 3 && st.status !== 4);
    $('agc-led').classList.toggle('on', st.online);

    // Measurement value or status.
    let text = '------';
    if (st.online && st.status != null) {
      if (st.status === 0 || ((st.status === 1 || st.status === 2) && (st.p.EVA ?? '').trim() === '1')) {
        text = lcdValue(st.pr, (st.p.FMT ?? '0').trim(), (st.p.DCD ?? '0').trim());
      } else {
        text = STATUS_TEXT[st.status] ?? `S${st.status}`;
      }
    }
    $('agc-value').textContent = text;

    // Top line: bar graph in measurement mode, otherwise the menu.
    // [name, value, value blinks]
    let parts = null;
    if (st.flash && Date.now() < st.flashUntil) {
      parts = [st.flash, '', false];
    } else if (st.mode === 'groups') {
      const g = curGroup();
      parts = g.name === '<' ? ['<', '', false] : [g.name.padEnd(17), '>', false];
    } else if (st.mode === 'items' || st.mode === 'edit') {
      const it = curItem();
      parts = it.label === '<' ? ['<', '', false]
        : [`${it.label} `, showValue(it, st.mode === 'edit' ? st.edit : valueOf(it)), st.mode === 'edit'];
    }
    const top = $('agc-toptext');
    $('agc-bar').style.display = parts ? 'none' : '';
    top.textContent = '';
    if (!parts) { drawBar(); return; }
    const a = document.createElement('span');
    a.textContent = parts[0];
    const b = document.createElement('span');
    b.textContent = parts[1];
    if (parts[2]) b.className = 'agc-blink';
    top.append(a, b);
  }

  // ── Key wiring (click, hold to repeat, keyboard) ───────────────────────
  $('agc-k-gear').addEventListener('click', gear);
  for (const [id, dir] of [['agc-k-up', 1], ['agc-k-down', -1]]) {
    const b = $(id);
    let hold = null, rep = null;
    const stop = () => { clearTimeout(hold); clearInterval(rep); hold = rep = null; };
    b.addEventListener('pointerdown', (e) => {
      e.preventDefault();
      move(dir);
      hold = setTimeout(() => { rep = setInterval(() => move(dir), 120); }, 1000);
    });
    for (const ev of ['pointerup', 'pointerleave', 'pointercancel']) b.addEventListener(ev, stop);
  }
  function onKey(e) {
    if (e.key === 'Escape') { close(); }
    else if (e.key === 'Enter') { e.preventDefault(); gear(); }
    else if (e.key === 'ArrowUp') { e.preventDefault(); move(1); }
    else if (e.key === 'ArrowDown') { e.preventDefault(); move(-1); }
  }
  document.addEventListener('keydown', onKey);
  function close() {
    st.closed = true;
    document.removeEventListener('keydown', onKey);
    overlay.remove();
  }
  $('agc-close').addEventListener('click', close);
  overlay.addEventListener('click', (e) => { if (e.target === overlay) close(); });

  // Blink an edited value.
  const blink = setInterval(() => {
    if (st.closed) { clearInterval(blink); return; }
    overlay.querySelectorAll('.agc-blink').forEach((el) => el.classList.toggle('agc-blink--off'));
  }, 400);

  render();
  start();
}

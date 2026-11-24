/**
 * Live system diagram, a simplified take on SemiProbe's Aachen drawing
 * ("Vacuum Setup 3.pptx", slide 1), animated from each system-update.
 *
 *   gauge ─ CHAMBER ─[V2]─< N2
 *              │
 *            TURBO ─[V1]─┐
 *                        │
 *                     SCROLL ─> exhaust
 *
 * State is shown by colour and motion, not words: valves green = open,
 * red = closed; pumps get a green outline while running; the rotor and
 * spiral turn; gas dashes run along the pipes gas can flow through; the
 * chamber shades amber (atmosphere) to blue (high vacuum) and its molecules
 * thin out. Only valves the configured rig has are drawn (sys.layout).
 */

const NS = 'http://www.w3.org/2000/svg';

// Geometry.
const CH = { x: 270, y: 120, w: 180, h: 110 };     // chamber
const TC = 345;                                     // turbo centre line
const FORE_X = 540;                                 // foreline vertical
const PORT_Y = 318;                                 // turbo exhaust port height
const SC = { cx: 540, cy: 420, r: 40 };             // scroll pump housing

function el(tag, attrs = {}, parent) {
  const e = document.createElementNS(NS, tag);
  for (const [k, v] of Object.entries(attrs)) e.setAttribute(k, v);
  if (parent) parent.appendChild(e);
  return e;
}

function text(parent, x, y, str, cls = 'sx-small', anchor = 'start') {
  const t = el('text', { x, y, class: cls, 'text-anchor': anchor }, parent);
  t.textContent = str;
  return t;
}

/** 0 at 1e-7 mbar or below, 1 at atmosphere. */
function pNorm(p) {
  if (p == null || !isFinite(p) || p <= 0) return null;
  return Math.min(1, Math.max(0, (Math.log10(p) + 7) / 10));
}

function fmtP(p) {
  if (p == null || !isFinite(p)) return '— mbar';
  return p >= 1 ? `${p.toFixed(1)} mbar` : `${p.toExponential(1)} mbar`;
}

/** A pipe plus a dashed overlay that animates when gas flows along it. */
function pipe(parent, d, flows) {
  el('path', { d, class: 'sx-pipe' }, parent);
  const flow = el('path', { d, class: 'sx-flow' }, parent);
  flows.push(flow);
  return flow;
}

/** A valve: bow-tie on the pipe, solenoid block beside it, short tag. */
function valve(parent, x, y, vertical, tag) {
  const g = el('g', {}, parent);
  const body = el('g', { transform: `translate(${x} ${y}) rotate(${vertical ? 90 : 0})` }, g);
  const tie = el('path', { d: 'M-12,-10 L0,0 L-12,10 Z M12,-10 L0,0 L12,10 Z', class: 'sx-valve' }, body);
  if (vertical) {
    el('line', { x1: x, y1: y, x2: x + 18, y2: y, class: 'sx-stem' }, g);
    el('rect', { x: x + 18, y: y - 9, width: 14, height: 18, rx: 2, class: 'sx-coil' }, g);
    text(g, x - 18, y + 5, tag, 'sx-tag', 'end');
  } else {
    el('line', { x1: x, y1: y, x2: x, y2: y - 16, class: 'sx-stem' }, g);
    el('rect', { x: x - 9, y: y - 32, width: 18, height: 16, rx: 2, class: 'sx-coil' }, g);
    text(g, x, y + 28, tag, 'sx-tag', 'middle');
  }
  return { g, tie };
}

export function createSchematic(host) {
  host.innerHTML = `
    <div class="trend-bar"><h2>System Diagram</h2>
      <span class="sx-step" id="sx-step">Idle</span></div>
    <div class="sx-wrap"></div>`;
  const wrap = host.querySelector('.sx-wrap');
  const stepEl = host.querySelector('#sx-step');
  const svg = el('svg', { viewBox: '200 86 470 386', preserveAspectRatio: 'xMidYMid meet', class: 'sx' }, wrap);

  // Brushed-metal fills for the pumps (fixed colours: they read in both themes).
  const defs = el('defs', {}, svg);
  const metal = el('linearGradient', { id: 'sx-metal', x1: 0, x2: 1, y1: 0, y2: 0 }, defs);
  [['0', '#8e959d'], ['0.35', '#e3e6ea'], ['0.6', '#c4c9cf'], ['1', '#80868e']]
    .forEach(([o, c]) => el('stop', { offset: o, 'stop-color': c }, metal));
  const grey = el('linearGradient', { id: 'sx-grey', x1: 0, x2: 0, y1: 0, y2: 1 }, defs);
  [['0', '#d5d8dc'], ['1', '#9aa0a7']].forEach(([o, c]) => el('stop', { offset: o, 'stop-color': c }, grey));
  el('clipPath', { id: 'sx-clip' }, defs).appendChild(
    el('rect', { x: CH.x + 3, y: CH.y + 3, width: CH.w - 6, height: CH.h - 6, rx: 3 }));

  const flows = [];
  const flow = {};

  // ── Pipes ──────────────────────────────────────────────────────────────
  const pipes = el('g', {}, svg);
  flow.vent = pipe(pipes, `M 560 ${CH.y + 18} H ${CH.x + CH.w}`, flows);                    // N2 in
  flow.neck = pipe(pipes, `M ${TC} ${CH.y + CH.h - 4} V ${PORT_Y} H 382`, flows);             // through the turbo
  flow.fore = pipe(pipes, `M 382 ${PORT_Y} H ${FORE_X} V ${SC.cy - SC.r}`, flows);
  flow.exh  = pipe(pipes, `M ${SC.cx - SC.r} ${SC.cy + 18} H 440`, flows);
  const roughG = el('g', {}, pipes);
  flow.rough = pipe(roughG, `M ${CH.x + CH.w} ${CH.y + CH.h - 20} H ${FORE_X} V ${PORT_Y}`, flows);
  el('path', { d: `M 450 ${SC.cy + 10} L 438 ${SC.cy + 18} L 450 ${SC.cy + 26}`, class: 'sx-arrow' }, pipes);
  el('path', { d: `M 552 ${CH.y + 10} L 564 ${CH.y + 18} L 552 ${CH.y + 26}`, class: 'sx-arrow' }, pipes);
  text(svg, 568, CH.y + 22, 'N₂', 'sx-small');

  // ── Chamber and its gauge ──────────────────────────────────────────────
  const chamber = el('rect', { x: CH.x, y: CH.y, width: CH.w, height: CH.h, rx: 4, class: 'sx-chamber' }, svg);
  const molG = el('g', { 'clip-path': 'url(#sx-clip)' }, svg);
  text(svg, CH.x + CH.w / 2, CH.y + 24, 'Chamber', 'sx-label', 'middle');
  const chP = text(svg, CH.x + CH.w / 2, CH.y + CH.h / 2 + 12, '', 'sx-big', 'middle');
  el('path', { d: `M ${CH.x - 16} ${CH.y + 32} H ${CH.x}`, class: 'sx-pipe-thin' }, svg);
  const gauge = el('rect', { x: CH.x - 40, y: CH.y + 20, width: 24, height: 24, class: 'sx-gauge-sq' }, svg);

  // ── Valves ─────────────────────────────────────────────────────────────
  const valves = {
    vent:     valve(svg, 505, CH.y + 18, false, 'V2'),
    backing:  valve(svg, 432, PORT_Y, false, 'V1'),
    gate:     valve(svg, TC, CH.y + CH.h + 14, true, 'Gate'),
    roughing: valve(svg, 500, CH.y + CH.h - 20, false, 'Rough'),
  };

  // ── Turbo, side view ───────────────────────────────────────────────────
  const turbo = el('g', {}, svg);
  // Proportions of the TV 1001 Navigator: a tall cylinder (taller than wide)
  // under an ISO 250 flange, the controller box underneath.
  const T0 = CH.y + CH.h;
  el('rect', { x: TC - 46, y: T0, width: 92, height: 10, rx: 2, fill: 'url(#sx-metal)', class: 'sx-edge' }, turbo);       // flange
  const tBody = el('rect', { x: TC - 35, y: T0 + 10, width: 70, height: 100, rx: 3, fill: 'url(#sx-metal)', class: 'sx-edge' }, turbo);
  // body seam
  el('line', { x1: TC - 35, y1: T0 + 78, x2: TC + 35, y2: T0 + 78, class: 'sx-seam' }, turbo);
  el('rect', { x: TC - 28, y: T0 + 64, width: 56, height: 9, fill: '#f4f4f4', opacity: 0.75 }, turbo);                 // name band
  el('rect', { x: TC + 35, y: PORT_Y - 7, width: 10, height: 14, fill: 'url(#sx-grey)', class: 'sx-edge' }, turbo);     // exhaust port
  el('rect', { x: TC - 38, y: T0 + 110, width: 76, height: 26, rx: 2, fill: 'url(#sx-grey)', class: 'sx-edge' }, turbo); // controller
  for (let i = 0; i < 5; i++) el('line', { x1: TC - 32, y1: T0 + 115 + i * 4, x2: TC - 12, y2: T0 + 115 + i * 4, class: 'sx-grille' }, turbo);
  const rcy = T0 + 36;
  el('circle', { cx: TC, cy: rcy, r: 24, class: 'sx-rotor-bay' }, turbo);
  const rotorP = el('g', { transform: `translate(${TC} ${rcy}) scale(0.8)` }, turbo);
  const rotor = el('g', {}, rotorP);
  for (let i = 0; i < 12; i++) {
    const a = (i / 12) * Math.PI * 2;
    el('line', { x1: Math.cos(a) * 6, y1: Math.sin(a) * 6, x2: Math.cos(a + 0.4) * 27, y2: Math.sin(a + 0.4) * 27, class: 'sx-blade' }, rotor);
  }
  el('circle', { cx: 0, cy: 0, r: 5, class: 'sx-hub' }, rotor);
  const tFrame = el('rect', { x: TC - 50, y: T0 - 2, width: 100, height: 142, rx: 5, class: 'sx-run-frame' }, turbo);
  text(svg, TC - 58, T0 + 56, 'Turbo', 'sx-label', 'end');
  const tSpeed = text(svg, TC - 58, T0 + 74, '', 'sx-value', 'end');

  // ── Scroll pump ────────────────────────────────────────────────────────
  const scroll = el('g', {}, svg);
  el('rect', { x: SC.cx - 6, y: SC.cy - SC.r - 8, width: 12, height: 10, fill: 'url(#sx-grey)', class: 'sx-edge' }, scroll);
  el('rect', { x: SC.cx + 22, y: SC.cy - 28, width: 70, height: 56, rx: 3, fill: 'url(#sx-grey)', class: 'sx-edge' }, scroll);
  for (let i = 0; i < 4; i++) el('line', { x1: SC.cx + 34 + i * 14, y1: SC.cy - 22, x2: SC.cx + 34 + i * 14, y2: SC.cy + 22, class: 'sx-grille' }, scroll);
  el('rect', { x: SC.cx - 30, y: SC.cy + SC.r - 6, width: 100, height: 8, rx: 2, fill: '#7d838a' }, scroll);
  el('circle', { cx: SC.cx, cy: SC.cy, r: SC.r, fill: 'url(#sx-grey)', class: 'sx-edge' }, scroll);
  el('circle', { cx: SC.cx, cy: SC.cy, r: SC.r - 9, class: 'sx-scroll-face' }, scroll);
  let spiral = '';
  for (let t = 0; t <= 4.4 * Math.PI; t += 0.25) {
    const r = 2 + t * 1.95;
    spiral += `${t === 0 ? 'M' : 'L'} ${(SC.cx + r * Math.cos(t)).toFixed(1)} ${(SC.cy + r * Math.sin(t)).toFixed(1)} `;
  }
  const spiralG = el('g', {}, scroll);
  el('path', { d: spiral, class: 'sx-spiral' }, spiralG);
  const sFrame = el('circle', { cx: SC.cx, cy: SC.cy, r: SC.r + 4, class: 'sx-run-frame' }, scroll);
  text(svg, SC.cx - SC.r - 10, SC.cy - 14, 'Scroll', 'sx-label', 'end');

  // ── State and animation ────────────────────────────────────────────────
  let sys = null;
  let rotorAngle = 0, spiralAngle = 0, dash = 0, last = performance.now();
  const molecules = [];

  function setMolecules(n) {
    while (molecules.length < n) {
      const c = el('circle', { r: 1.7, class: 'sx-mol' }, molG);
      molecules.push({ c, x: CH.x + Math.random() * CH.w, y: CH.y + Math.random() * CH.h,
                       vx: (Math.random() - 0.5) * 30, vy: (Math.random() - 0.5) * 30 });
    }
    while (molecules.length > n) molecules.pop().c.remove();
  }

  function frame(now) {
    const dt = Math.min(0.1, (now - last) / 1000);
    last = now;
    if (sys) {
      const n = pNorm(sys.chamber_mbar);
      rotorAngle = (rotorAngle + (sys.turbo_speed_pct / 100) * 2200 * dt) % 360;
      rotor.setAttribute('transform', `rotate(${rotorAngle.toFixed(1)})`);
      if (sys.outputs.scroll_on) spiralAngle = (spiralAngle + 160 * dt) % 360;
      spiralG.setAttribute('transform', `rotate(${spiralAngle.toFixed(1)} ${SC.cx} ${SC.cy})`);
      dash -= (18 + 70 * (n ?? 0.5)) * dt;
      for (const f of flows) f.style.strokeDashoffset = dash.toFixed(1);
      for (const m of molecules) {
        m.x += m.vx * dt; m.y += m.vy * dt;
        if (m.x < CH.x + 4 || m.x > CH.x + CH.w - 4) m.vx = -m.vx;
        if (m.y < CH.y + 4 || m.y > CH.y + CH.h - 4) m.vy = -m.vy;
        m.c.setAttribute('cx', m.x.toFixed(1));
        m.c.setAttribute('cy', m.y.toFixed(1));
      }
    }
    requestAnimationFrame(frame);
  }
  requestAnimationFrame(frame);

  return {
    /** A system-update from the backend. */
    update(s) {
      sys = s;
      const o = s.outputs, lay = s.layout ?? {};
      const p = s.chamber_mbar, n = pNorm(p);

      const hue = n == null ? 0 : 215 - 180 * n;     // blue (vacuum) .. amber (atmosphere)
      chamber.style.fill = n == null ? 'var(--bg-panel-alt)' : `hsla(${hue.toFixed(0)}, 60%, 50%, 0.18)`;
      chamber.style.stroke = n == null ? 'var(--text)' : `hsl(${hue.toFixed(0)}, 45%, 45%)`;
      setMolecules(n == null ? 0 : Math.round(3 + 57 * n));
      chP.textContent = fmtP(p);
      gauge.classList.toggle('bad', p == null);

      const fitted = { vent: lay.vent !== false, backing: !!lay.backing, gate: !!lay.gate, roughing: !!lay.roughing };
      for (const k of Object.keys(valves)) {
        valves[k].g.style.display = fitted[k] ? '' : 'none';
        const unknown = !!o.unknown?.[k];
        valves[k].tie.classList.toggle('open', !unknown && !!o[k]);
        valves[k].tie.classList.toggle('unknown', unknown);
      }
      roughG.style.display = fitted.roughing ? '' : 'none';

      // Where gas can flow right now.
      const backingOpen = !fitted.backing || o.backing;
      const pumpPath = o.scroll_on && backingOpen;
      const spinning = s.turbo_speed_pct >= 1;
      const on = (f, yes) => {
        f.classList.toggle('on', !!yes);
        f.style.opacity = yes ? (0.35 + 0.65 * (n ?? 0.5)).toFixed(2) : '';
      };
      on(flow.vent, o.vent);
      on(flow.neck, (!fitted.gate || o.gate) && (pumpPath || spinning) && !o.vent);
      on(flow.fore, pumpPath);
      on(flow.exh, pumpPath || (fitted.roughing && o.roughing && o.scroll_on));
      on(flow.rough, fitted.roughing && o.roughing && o.scroll_on);

      const fault = s.turbo_state === 'Faulted';
      tFrame.classList.toggle('on', s.turbo_powered && !fault);
      tFrame.classList.toggle('fault', fault);
      tBody.classList.toggle('fault', fault);
      tSpeed.textContent = fault ? 'FAULT' : `${Math.round(s.turbo_speed_pct)} %`;
      sFrame.classList.toggle('on', o.scroll_on);
    },

    /** A seq-update: the step being run (title only). */
    step(u) {
      stepEl.textContent = u.state === 'Idle' ? 'Idle' : u.title;
      stepEl.title = u.message ?? '';
    },
  };
}

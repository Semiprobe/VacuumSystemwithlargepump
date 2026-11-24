/**
 * Live trend plot: chamber pressure, turbo speed and turbo temperature over time.
 *
 * Three stacked charts on one shared time axis (different units never share a
 * y-axis). Pressure uses a log scale snapped to whole decades. Samples keep
 * arriving while the view is paused; "Live" jumps back to the newest data.
 * Hovering shows a crosshair across all three charts and the values at that time.
 */

const MAX_AGE_MS = 4 * 60 * 60 * 1000;   // keep 4 h of history (~58k samples at 4 Hz)

const SERIES = [
  { key: 'p', title: 'Chamber Pressure', unit: 'mbar', color: '--accent', log: true,
    fmt: (v) => (v >= 1 ? v.toFixed(2) : v.toExponential(2)) },
  { key: 's', title: 'Turbo Speed', unit: '%', color: '--ok', fixed: [0, 100],
    fmt: (v) => v.toFixed(0) },
  { key: 't', title: 'Turbo Temperature', unit: '°C', color: '--bad',
    fmt: (v) => v.toFixed(1) },
];

export function createTrend(host) {
  host.innerHTML = `
    <div class="trend-bar">
      <h2>Trends</h2>
      <div class="trend-ranges" role="group" aria-label="Time window">
        ${[['1 min', 60e3], ['5 min', 300e3], ['15 min', 900e3], ['1 h', 3600e3], ['All', 0]]
          .map(([l, ms]) => `<button class="seg" data-ms="${ms}">${l}</button>`).join('')}
      </div>
      <button class="seg" id="trend-pause" title="Freeze the view (data keeps recording)">❚❚ Pause</button>
      <button class="seg" id="trend-clear" title="Clear the plotted history">Clear</button>
    </div>
    <div class="trend-plot"><canvas></canvas><div class="trend-tip" hidden></div></div>`;

  const canvas = host.querySelector('canvas');
  const tip = host.querySelector('.trend-tip');
  const ctx = canvas.getContext('2d');
  const data = [];               // { t, p, s, tp } in time order
  let windowMs = 300e3;          // default: last 5 minutes
  let paused = false;
  let frozenEnd = 0;             // view end time while paused
  let hoverX = null;             // css px within the canvas, or null
  let drawQueued = false;

  // ── Controls ──────────────────────────────────────────────────────────────
  const rangeBtns = [...host.querySelectorAll('.trend-ranges .seg')];
  const markRange = () => rangeBtns.forEach((b) => b.classList.toggle('on', +b.dataset.ms === windowMs));
  rangeBtns.forEach((b) => b.addEventListener('click', () => { windowMs = +b.dataset.ms; markRange(); redraw(); }));
  markRange();

  const pauseBtn = host.querySelector('#trend-pause');
  pauseBtn.addEventListener('click', () => {
    paused = !paused;
    frozenEnd = data.length ? data[data.length - 1].t : Date.now();
    pauseBtn.innerHTML = paused ? '▶ Live' : '❚❚ Pause';
    pauseBtn.classList.toggle('on', paused);
    redraw();
  });
  host.querySelector('#trend-clear').addEventListener('click', () => { data.length = 0; redraw(); });

  canvas.addEventListener('mousemove', (e) => { hoverX = e.offsetX; redraw(); });
  canvas.addEventListener('mouseleave', () => { hoverX = null; tip.hidden = true; redraw(); });
  new ResizeObserver(redraw).observe(canvas.parentElement);
  // Theme switch changes the colours: redraw when data-theme flips.
  new MutationObserver(redraw).observe(document.documentElement, { attributes: true, attributeFilter: ['data-theme'] });

  // ── Data in ───────────────────────────────────────────────────────────────
  function push(sys) {
    const t = Date.now();
    const p = sys.chamber_mbar;
    data.push({
      t,
      p: p != null && isFinite(p) && p > 0 ? p : null,
      s: isFinite(sys.turbo_speed_pct) ? sys.turbo_speed_pct : null,
      t_: sys.turbo_temp_c != null && isFinite(sys.turbo_temp_c) ? sys.turbo_temp_c : null,
    });
    // Drop history older than MAX_AGE_MS (in chunks, so it's cheap).
    if (data.length > 1000 && t - data[0].t > MAX_AGE_MS + 60e3) {
      const cut = data.findIndex((d) => t - d.t <= MAX_AGE_MS);
      data.splice(0, cut);
    }
    if (!paused) redraw();
  }
  const val = (d, key) => (key === 't' ? d.t_ : d[key]);

  // ── Drawing ───────────────────────────────────────────────────────────────
  function redraw() {
    if (drawQueued) return;
    drawQueued = true;
    requestAnimationFrame(() => { drawQueued = false; draw(); });
  }

  function draw() {
    const box = canvas.parentElement.getBoundingClientRect();
    const W = Math.max(100, Math.floor(box.width)), H = Math.max(90, Math.floor(box.height));
    const dpr = window.devicePixelRatio || 1;
    if (canvas.width !== W * dpr || canvas.height !== H * dpr) {
      canvas.width = W * dpr; canvas.height = H * dpr;
      canvas.style.width = W + 'px'; canvas.style.height = H + 'px';
    }
    ctx.setTransform(dpr, 0, 0, dpr, 0, 0);
    ctx.clearRect(0, 0, W, H);

    const css = getComputedStyle(document.documentElement);
    const c = (v) => css.getPropertyValue(v).trim();
    const textCol = c('--text'), mutedCol = c('--muted'), gridCol = c('--border-soft'), axisCol = c('--border');
    ctx.font = '10px Segoe UI, sans-serif';

    // Plot area: y-axis labels on the left, time labels along the bottom.
    const L = 48, R = 8, T = 6, B = 16, GAP = 12;
    const plotW = W - L - R;
    const bandH = (H - T - B - GAP * (SERIES.length - 1)) / SERIES.length;

    // Visible time span.
    const last = data.length ? data[data.length - 1].t : Date.now();
    const tEnd = paused ? frozenEnd : last;
    const tStart = windowMs ? tEnd - windowMs : (data.length ? data[0].t : tEnd - 60e3);
    const span = Math.max(1000, tEnd - tStart);
    const xOf = (t) => L + ((t - tStart) / span) * plotW;

    // Indices of the visible slice (binary search on time).
    const lo = lowerBound(tStart), hi = lowerBound(tEnd + 1);
    const vis = data.slice(Math.max(0, lo - 1), hi);

    // Hovered sample (nearest in time).
    let hov = null;
    if (hoverX != null && hoverX >= L && hoverX <= L + plotW && vis.length) {
      const th = tStart + ((hoverX - L) / plotW) * span;
      const i = lowerBound(th);
      const a = data[Math.max(0, i - 1)], b = data[Math.min(data.length - 1, i)];
      hov = Math.abs(a.t - th) < Math.abs(b.t - th) ? a : b;
      if (hov.t < tStart || hov.t > tEnd) hov = null;
    }

    SERIES.forEach((sr, k) => {
      const top = T + k * (bandH + GAP), bot = top + bandH;

      // y-range
      let ymin, ymax;
      const vals = vis.map((d) => val(d, sr.key)).filter((v) => v != null);
      if (sr.fixed) [ymin, ymax] = sr.fixed;
      else if (sr.log) {
        const mn = vals.length ? Math.min(...vals) : 1e-3, mx = vals.length ? Math.max(...vals) : 1e3;
        // Margin so a value right on a decade doesn't sit on the chart edge.
        ymin = Math.floor(Math.log10(mn) - 0.25); ymax = Math.ceil(Math.log10(mx) + 0.25);
        if (ymax - ymin < 1) ymax = ymin + 1;
      } else {
        const mn = vals.length ? Math.min(...vals) : 20, mx = vals.length ? Math.max(...vals) : 40;
        const pad = Math.max(1, (mx - mn) * 0.15);
        ymin = Math.floor(mn - pad); ymax = Math.ceil(mx + pad);
      }
      const yOf = (v) => {
        const f = sr.log ? (Math.log10(v) - ymin) / (ymax - ymin) : (v - ymin) / (ymax - ymin);
        return bot - Math.min(1, Math.max(0, f)) * bandH;
      };

      // Grid + y labels (recessive).
      ctx.strokeStyle = gridCol; ctx.lineWidth = 1; ctx.fillStyle = mutedCol;
      ctx.textAlign = 'right'; ctx.textBaseline = 'middle';
      const ticks = sr.log ? decadeTicks(ymin, ymax) : niceTicks(ymin, ymax, 3);
      for (const tv of ticks) {
        const v = sr.log ? 10 ** tv : tv;
        const y = Math.round(yOf(v)) + 0.5;
        ctx.beginPath(); ctx.moveTo(L, y); ctx.lineTo(L + plotW, y); ctx.stroke();
        // Keep edge labels inside their own band.
        ctx.textBaseline = y <= top + 6 ? 'top' : y >= bot - 6 ? 'bottom' : 'middle';
        ctx.fillText(sr.log ? `1e${tv}` : `${tv}`, L - 5, Math.min(bot, Math.max(top, y)));
      }
      ctx.strokeStyle = axisCol;
      ctx.strokeRect(L + 0.5, top + 0.5, plotW - 1, bandH - 1);

      // Title + latest value, top-left inside the band (text colours, not series colour).
      const latest = [...vis].reverse().find((d) => val(d, sr.key) != null);
      ctx.textAlign = 'left'; ctx.textBaseline = 'top';
      ctx.fillStyle = sr.color ? c(sr.color) : textCol;
      ctx.fillRect(L + 6, top + 6, 8, 2);
      ctx.fillStyle = mutedCol;
      ctx.fillText(sr.title, L + 18, top + 2);
      if (latest) {
        const w = ctx.measureText(sr.title).width;
        ctx.fillStyle = textCol;
        ctx.font = 'bold 10px Segoe UI, sans-serif';
        ctx.fillText(`${sr.fmt(val(latest, sr.key))} ${sr.unit}`, L + 24 + w, top + 2);
        ctx.font = '10px Segoe UI, sans-serif';
      }

      // Line, decimated to min/max per pixel column; gaps where a reading is missing.
      ctx.save();
      ctx.beginPath(); ctx.rect(L, top, plotW, bandH); ctx.clip();
      ctx.strokeStyle = c(sr.color); ctx.lineWidth = 2; ctx.lineJoin = 'round';
      ctx.beginPath();
      let pen = false, col = null, cmin = 0, cmax = 0, clast = 0;
      const flush = () => {
        if (col == null) return;
        const yA = yOf(cmin), yB = yOf(cmax), yL = yOf(clast);
        if (!pen) { ctx.moveTo(col, yL); pen = true; }
        if (yA !== yB) { ctx.lineTo(col, yA); ctx.lineTo(col, yB); }
        ctx.lineTo(col, yL);
      };
      for (const d of vis) {
        const v = val(d, sr.key);
        if (v == null) { flush(); col = null; pen = false; continue; }
        const x = Math.round(xOf(d.t));
        if (x !== col) { flush(); col = x; cmin = cmax = clast = v; }
        else { cmin = Math.min(cmin, v); cmax = Math.max(cmax, v); clast = v; }
      }
      flush();
      ctx.stroke();

      // Hover dot.
      if (hov && val(hov, sr.key) != null) {
        const x = xOf(hov.t), y = yOf(val(hov, sr.key));
        ctx.fillStyle = c('--bg-panel'); ctx.beginPath(); ctx.arc(x, y, 5, 0, Math.PI * 2); ctx.fill();
        ctx.fillStyle = c(sr.color); ctx.beginPath(); ctx.arc(x, y, 3.5, 0, Math.PI * 2); ctx.fill();
      }
      ctx.restore();
    });

    // Time axis labels.
    ctx.fillStyle = mutedCol; ctx.textBaseline = 'top';
    const nT = Math.max(2, Math.floor(plotW / 110));
    for (let i = 0; i <= nT; i++) {
      const t = tStart + (span * i) / nT;
      ctx.textAlign = i === 0 ? 'left' : i === nT ? 'right' : 'center';
      ctx.fillText(fmtTime(t, span), L + (plotW * i) / nT, H - B + 3);
    }

    if (!vis.length) {
      ctx.fillStyle = mutedCol; ctx.textAlign = 'center'; ctx.textBaseline = 'middle';
      ctx.fillText('Waiting for readings…', L + plotW / 2, H / 2);
    }

    // Crosshair + tooltip.
    if (hov) {
      const x = Math.round(xOf(hov.t)) + 0.5;
      ctx.strokeStyle = mutedCol; ctx.lineWidth = 1; ctx.setLineDash([3, 3]);
      ctx.beginPath(); ctx.moveTo(x, T); ctx.lineTo(x, H - B); ctx.stroke();
      ctx.setLineDash([]);
      tip.innerHTML = `<b>${new Date(hov.t).toLocaleTimeString()}</b>` + SERIES.map((sr) => {
        const v = val(hov, sr.key);
        return `<div><i style="background:${c(sr.color)}"></i>${sr.title}<span>${v == null ? '—' : sr.fmt(v) + ' ' + sr.unit}</span></div>`;
      }).join('');
      tip.hidden = false;
      const tw = tip.offsetWidth;
      tip.style.left = (x + 12 + tw > W ? x - 12 - tw : x + 12) + 'px';
      tip.style.top = '6px';
    } else tip.hidden = true;
  }

  function lowerBound(t) {
    let a = 0, b = data.length;
    while (a < b) { const m = (a + b) >> 1; if (data[m].t < t) a = m + 1; else b = m; }
    return a;
  }

  return { push };
}

function decadeTicks(a, b) {
  const step = Math.max(1, Math.ceil((b - a) / 4));
  const out = [];
  for (let e = a; e <= b; e += step) out.push(e);
  return out;
}

function niceTicks(a, b, n) {
  const raw = (b - a) / n;
  const mag = 10 ** Math.floor(Math.log10(raw));
  const step = [1, 2, 5, 10].map((m) => m * mag).find((s) => s >= raw) || raw;
  const out = [];
  for (let v = Math.ceil(a / step) * step; v <= b + 1e-9; v += step) out.push(+v.toFixed(6));
  return out;
}

function fmtTime(t, span) {
  const d = new Date(t);
  const hh = String(d.getHours()).padStart(2, '0'), mm = String(d.getMinutes()).padStart(2, '0');
  const ss = String(d.getSeconds()).padStart(2, '0');
  return span > 3 * 3600e3 ? `${hh}:${mm}` : `${hh}:${mm}:${ss}`;
}

// Wykres ruchu i odchylenia od pustego pokoju (w jednostkach progu) na canvasie.
// Dane w buforze pierścieniowym (typed arrays), rysowanie tylko po zmianie danych
// albo w trakcie płynnej zmiany zakresu osi Y.

const COLORS = {
  motion: "#ff5c7a",
  deviation: "#ffb648",
  threshold: "rgba(255,255,255,0.6)",
  grid: "rgba(255,255,255,0.07)",
  text: "rgba(228,233,255,0.55)",
};
export const STATE_COLORS = ["#19d3a2", "#ff4d6d", "#ffb020"]; // 0 pusto, 1 ruch, 2 bez ruchu

const GAP_S = 1.0; // przerwa w danych dłuższa niż GAP_S = przerwana linia

export class Chart {
  constructor(canvas, { windowS = 30, capacity = 16384 } = {}) {
    this.canvas = canvas;
    this.ctx = canvas.getContext("2d");
    this.windowS = windowS;
    this.cap = capacity;
    this.t = new Float64Array(capacity);
    this.m = new Float32Array(capacity);
    this.d = new Float32Array(capacity);
    this.s = new Int8Array(capacity);
    this.start = 0;
    this.len = 0;
    this.yMax = 2;
    this.yTarget = 2;
    this.dirty = true;
    this.lastTs = 0;
    this.w = 0;
    this.h = 0;
    this.dpr = 1;
    new ResizeObserver((entries) => {
      const r = entries[0].contentRect;
      this.resize(r.width, r.height);
    }).observe(canvas.parentElement);
  }

  reset() {
    this.start = 0;
    this.len = 0;
    this.dirty = true;
  }

  push(t, m, d, s) {
    let i;
    if (this.len < this.cap) {
      i = (this.start + this.len) % this.cap;
      this.len++;
    } else {
      i = this.start;
      this.start = (this.start + 1) % this.cap;
    }
    this.t[i] = t;
    this.m[i] = m == null ? NaN : m;
    this.d[i] = d == null ? NaN : d;
    this.s[i] = s == null ? -1 : s;
    this.dirty = true;
  }

  resize(w, h) {
    this.dpr = Math.min(window.devicePixelRatio || 1, 2);
    this.w = w;
    this.h = h;
    this.canvas.width = Math.max(1, Math.round(w * this.dpr));
    this.canvas.height = Math.max(1, Math.round(h * this.dpr));
    this.dirty = true;
  }

  idx(k) {
    return (this.start + k) % this.cap;
  }

  // Zwraca true, gdy potrzebna jest kolejna klatka (animacja osi Y).
  draw(ts) {
    const dt = this.lastTs ? Math.min(0.1, (ts - this.lastTs) / 1000) : 0.016;
    this.lastTs = ts;
    if (!this.w || !this.h) return false;

    let tEnd = 0;
    let tStart = 0;
    if (this.len) {
      tEnd = this.t[this.idx(this.len - 1)];
      tStart = tEnd - this.windowS;
      // Starsze niż okno (z zapasem) wypadają z bufora
      while (this.len && this.t[this.start] < tStart - 2) {
        this.start = (this.start + 1) % this.cap;
        this.len--;
      }
    }

    if (this.dirty) {
      let maxV = 0;
      for (let k = 0; k < this.len; k++) {
        const i = this.idx(k);
        if (this.t[i] < tStart) continue;
        const a = this.m[i];
        const b = this.d[i];
        if (a > maxV) maxV = a;
        if (b > maxV) maxV = b;
      }
      this.yTarget = Math.max(1.5, Math.ceil(maxV * 1.15 * 2) / 2);
    }
    const diff = this.yTarget - this.yMax;
    const animating = Math.abs(diff) > 0.004;
    this.yMax = animating ? this.yMax + diff * Math.min(1, dt * 6) : this.yTarget;
    if (!this.dirty && !animating) return false;
    this.dirty = false;
    this.render(tStart);
    return animating;
  }

  render(tStart) {
    const { ctx, w, h, dpr, windowS } = this;
    ctx.setTransform(dpr, 0, 0, dpr, 0, 0);
    ctx.clearRect(0, 0, w, h);

    const padL = 34;
    const padR = 8;
    const padT = 8;
    const padB = 34;
    const pw = Math.max(10, w - padL - padR);
    const ph = Math.max(10, h - padT - padB);
    const yMax = this.yMax;
    const X = (t) => padL + ((t - tStart) / windowS) * pw;
    const Y = (v) => padT + ph - (Math.min(v, yMax * 1.05) / yMax) * ph;

    // Siatka i opisy osi Y
    const step = yMax <= 3 ? 0.5 : yMax <= 6 ? 1 : yMax <= 15 ? 2.5 : yMax <= 40 ? 5 : 10;
    ctx.font = "11px system-ui, -apple-system, Segoe UI, sans-serif";
    ctx.textBaseline = "middle";
    ctx.textAlign = "right";
    ctx.lineWidth = 1;
    ctx.strokeStyle = COLORS.grid;
    ctx.fillStyle = COLORS.text;
    ctx.beginPath();
    for (let v = 0; v <= yMax + 1e-9; v += step) {
      const y = Math.round(Y(v)) + 0.5;
      ctx.moveTo(padL, y);
      ctx.lineTo(padL + pw, y);
      ctx.fillText(`${+v.toFixed(1)}×`, padL - 6, y);
    }
    ctx.stroke();

    // Opisy osi X (co 5 s, 0 = teraz)
    ctx.textAlign = "center";
    ctx.textBaseline = "top";
    for (let s = 0; s <= windowS; s += 5) {
      const x = padL + pw - (s / windowS) * pw;
      ctx.fillText(s === 0 ? "teraz" : `−${s} s`, Math.min(Math.max(x, padL + 12), padL + pw - 14), padT + ph + 16);
    }

    // Próg = 1
    const yThr = Math.round(Y(1)) + 0.5;
    ctx.save();
    ctx.setLineDash([5, 4]);
    ctx.strokeStyle = COLORS.threshold;
    ctx.lineWidth = 1.25;
    ctx.beginPath();
    ctx.moveTo(padL, yThr);
    ctx.lineTo(padL + pw, yThr);
    ctx.stroke();
    ctx.restore();

    if (!this.len) return;

    const motion = this.segments(this.m, tStart, X, Y, pw);
    const deviation = this.segments(this.d, tStart, X, Y, pw);
    const base = padT + ph;

    // Wypełnienie pod krzywą ruchu
    const grad = ctx.createLinearGradient(0, padT, 0, base);
    grad.addColorStop(0, "rgba(255,92,122,0.28)");
    grad.addColorStop(1, "rgba(255,92,122,0)");
    ctx.fillStyle = grad;
    for (const seg of motion) {
      if (seg.length < 4) continue;
      ctx.beginPath();
      ctx.moveTo(seg[0], base);
      for (let k = 0; k < seg.length; k += 2) ctx.lineTo(seg[k], seg[k + 1]);
      ctx.lineTo(seg[seg.length - 2], base);
      ctx.closePath();
      ctx.fill();
    }

    ctx.lineJoin = "round";
    ctx.lineCap = "round";
    this.stroke(deviation, COLORS.deviation);
    this.stroke(motion, COLORS.motion);

    // Pasek stanu detektora w czasie
    const stripY = padT + ph + 5;
    const stripH = 5;
    ctx.save();
    ctx.beginPath();
    if (ctx.roundRect) ctx.roundRect(padL, stripY, pw, stripH, stripH / 2);
    else ctx.rect(padL, stripY, pw, stripH);
    ctx.clip();
    ctx.fillStyle = "rgba(255,255,255,0.06)";
    ctx.fillRect(padL, stripY, pw, stripH);
    let runState = -2;
    let runX = 0;
    let prevT = 0;
    const flush = (xEnd) => {
      if (runState >= 0 && xEnd > runX) {
        ctx.fillStyle = STATE_COLORS[runState];
        ctx.fillRect(runX, stripY, xEnd - runX + 0.5, stripH);
      }
    };
    for (let k = 0; k < this.len; k++) {
      const i = this.idx(k);
      const t = this.t[i];
      if (t < tStart) continue;
      const st = this.s[i];
      const x = Math.max(padL, X(t));
      if (st !== runState || t - prevT > GAP_S) {
        flush(runState >= 0 && t - prevT <= GAP_S ? x : X(prevT));
        runState = st;
        runX = x;
      }
      prevT = t;
    }
    flush(X(prevT));
    ctx.restore();
  }

  // Punkty serii jako odcinki [x0,y0,x1,y1,...]; przy gęstych danych min/max na piksel.
  segments(arr, tStart, X, Y, pw) {
    const out = [];
    let seg = null;
    let prevT = -Infinity;
    let visible = 0;
    for (let k = 0; k < this.len; k++) if (this.t[this.idx(k)] >= tStart) visible++;
    const decimate = visible > pw * 2;
    let bx = -1;
    let bmin = 0;
    let bmax = 0;
    let bfirstMin = true;
    const flushBucket = () => {
      if (bx < 0 || !seg) return;
      const a = bfirstMin ? bmin : bmax;
      const b = bfirstMin ? bmax : bmin;
      seg.push(bx, Y(a));
      if (a !== b) seg.push(bx, Y(b));
    };
    for (let k = 0; k < this.len; k++) {
      const i = this.idx(k);
      const t = this.t[i];
      if (t < tStart) continue;
      const v = arr[i];
      // Pojedyncze ramki odrzucone przez filtry pomijamy; linię przerywa dopiero przerwa w czasie
      if (Number.isNaN(v)) continue;
      if (t - prevT > GAP_S) {
        if (decimate) flushBucket();
        bx = -1;
        if (seg && seg.length) out.push(seg);
        seg = null;
      }
      prevT = t;
      if (!seg) seg = [];
      const x = X(t);
      if (!decimate) {
        seg.push(x, Y(v));
        continue;
      }
      const px = Math.round(x);
      if (px !== bx) {
        flushBucket();
        bx = px;
        bmin = bmax = v;
        bfirstMin = true;
      } else {
        if (v < bmin) { bmin = v; bfirstMin = false; }
        if (v > bmax) { bmax = v; }
      }
    }
    if (decimate) flushBucket();
    if (seg && seg.length) out.push(seg);
    return out;
  }

  stroke(segments, color) {
    const ctx = this.ctx;
    for (const pass of [{ w: 6, a: 0.16 }, { w: 2, a: 1 }]) {
      ctx.globalAlpha = pass.a;
      ctx.strokeStyle = color;
      ctx.lineWidth = pass.w;
      ctx.beginPath();
      for (const seg of segments) {
        ctx.moveTo(seg[0], seg[1]);
        for (let k = 2; k < seg.length; k += 2) ctx.lineTo(seg[k], seg[k + 1]);
      }
      ctx.stroke();
    }
    ctx.globalAlpha = 1;
  }
}

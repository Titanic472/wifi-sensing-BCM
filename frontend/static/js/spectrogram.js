// Przewijany spektrogram CSI (podnośna × czas) budowany w przeglądarce.
// Kolumna = przedział czasu BIN_S (czas z ramek backendu), kilka ramek w przedziale
// jest uśrednianych. Obraz ma rozmiar kolumny × podnośne i jest skalowany na canvas;
// normalizacja kolorów: percentyle 2–98 z histogramu, wygładzane między klatkami.

const BIN_S = 0.1;
const FILL_GAP_BINS = 10; // brak ramek do 1 s = powtórz poprzednią kolumnę
const RELENGTH_FRAMES = 5; // tyle ramek nowej długości z rzędu = nowy układ podnośnych

// Viridis (punkty kontrolne), interpolowany do 256 kolorów
const VIRIDIS = [
  [0.0, 68, 1, 84], [0.125, 72, 40, 120], [0.25, 62, 73, 137], [0.375, 49, 104, 142],
  [0.5, 38, 130, 142], [0.625, 31, 158, 137], [0.75, 53, 183, 121], [0.875, 110, 206, 88],
  [1.0, 253, 231, 37],
];

function buildLut() {
  const lut = new Uint32Array(256);
  for (let i = 0; i < 256; i++) {
    const x = i / 255;
    let k = 0;
    while (k < VIRIDIS.length - 2 && x > VIRIDIS[k + 1][0]) k++;
    const [x0, r0, g0, b0] = VIRIDIS[k];
    const [x1, r1, g1, b1] = VIRIDIS[k + 1];
    const f = (x - x0) / (x1 - x0);
    const r = Math.round(r0 + (r1 - r0) * f);
    const g = Math.round(g0 + (g1 - g0) * f);
    const b = Math.round(b0 + (b1 - b0) * f);
    // Najniższe wartości półprzezroczyste: wtapiają się w szkło karty
    const a = Math.round(255 * Math.min(1, 0.35 + x * 4.5));
    lut[i] = (a << 24) | (b << 16) | (g << 8) | r; // little-endian RGBA
  }
  return lut;
}
const LUT = buildLut();

export class Spectrogram {
  constructor(canvas, { windowS = 30 } = {}) {
    this.canvas = canvas;
    this.ctx = canvas.getContext("2d");
    this.cols = Math.round(windowS / BIN_S);
    this.windowS = windowS;
    this.off = document.createElement("canvas");
    this.offCtx = this.off.getContext("2d");
    this.w = 0;
    this.h = 0;
    this.dpr = 1;
    this.reset();
    new ResizeObserver((entries) => {
      const r = entries[0].contentRect;
      this.resize(r.width, r.height);
    }).observe(canvas.parentElement);
  }

  get hasData() {
    return this.headBin !== null;
  }

  reset() {
    this.rows = 0;
    this.acc = null;
    this.cnt = new Uint16Array(this.cols);
    this.colBin = new Float64Array(this.cols).fill(-1);
    this.headBin = null;
    this.pendingLen = 0;
    this.pendingCount = 0;
    this.lo = null;
    this.hi = null;
    this.image = null;
    this.dirty = true;
  }

  setRows(rows) {
    this.rows = rows;
    this.acc = new Float32Array(this.cols * rows);
    this.cnt.fill(0);
    this.colBin.fill(-1);
    this.headBin = null;
    this.off.width = this.cols;
    this.off.height = rows;
    this.image = this.offCtx.createImageData(this.cols, rows);
    this.lo = null;
    this.hi = null;
  }

  push(t, amps) {
    const n = amps.length;
    if (!n) return;
    if (n !== this.rows) {
      // Jak w starym GUI: ramki innej długości pomijamy, chyba że nowa długość się utrzyma
      if (n === this.pendingLen) this.pendingCount++;
      else { this.pendingLen = n; this.pendingCount = 1; }
      if (this.rows && this.pendingCount < RELENGTH_FRAMES) return;
      this.setRows(n);
    }
    this.pendingCount = 0;

    const bin = Math.floor(t / BIN_S);
    if (this.headBin === null) this.headBin = bin;
    if (bin > this.headBin) {
      const from = Math.max(this.headBin + 1, bin - this.cols + 1);
      for (let b = from; b <= bin; b++) {
        const c = ((b % this.cols) + this.cols) % this.cols;
        this.cnt[c] = 0;
        this.colBin[c] = b;
        this.acc.fill(0, c * this.rows, (c + 1) * this.rows);
      }
      this.headBin = bin;
    } else if (bin <= this.headBin - this.cols) {
      return; // starsze niż okno
    }
    const c = ((bin % this.cols) + this.cols) % this.cols;
    if (this.colBin[c] !== bin) {
      this.colBin[c] = bin;
      this.cnt[c] = 0;
      this.acc.fill(0, c * this.rows, (c + 1) * this.rows);
    }
    const base = c * this.rows;
    for (let r = 0; r < n; r++) this.acc[base + r] += amps[r];
    this.cnt[c]++;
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

  // Źródłowa kolumna dla każdej kolumny obrazu (-1 = brak danych)
  sourceColumns() {
    const { cols, headBin } = this;
    const src = new Int32Array(cols).fill(-1);
    let last = -1;
    let lastBin = -Infinity;
    for (let x = 0; x < cols; x++) {
      const b = headBin - (cols - 1) + x;
      const c = ((b % cols) + cols) % cols;
      if (this.colBin[c] === b && this.cnt[c] > 0) {
        src[x] = c;
        last = c;
        lastBin = b;
      } else if (last >= 0 && b - lastBin <= FILL_GAP_BINS) {
        src[x] = last;
      }
    }
    return src;
  }

  updateRange(src) {
    const hist = new Uint32Array(256);
    let total = 0;
    const { rows, acc, cnt } = this;
    for (let x = 0; x < src.length; x++) {
      const c = src[x];
      if (c < 0) continue;
      const k = 1 / cnt[c];
      const base = c * rows;
      for (let r = 0; r < rows; r++) {
        const v = acc[base + r] * k;
        if (v <= 0) continue; // podnośne zerowe (nieaktywne) nie wpływają na skalę
        hist[v > 255 ? 255 : v | 0]++;
        total++;
      }
    }
    if (!total) return;
    const pick = (p) => {
      const target = total * p;
      let sum = 0;
      for (let i = 0; i < 256; i++) {
        sum += hist[i];
        if (sum >= target) return i;
      }
      return 255;
    };
    const lo = pick(0.02);
    const hi = Math.max(lo + 4, pick(0.98) + 1);
    if (this.lo === null) {
      this.lo = lo;
      this.hi = hi;
    } else {
      this.lo += (lo - this.lo) * 0.15;
      this.hi += (hi - this.hi) * 0.15;
    }
  }

  draw() {
    if (!this.dirty || !this.w || !this.h) return;
    this.dirty = false;
    const { ctx, w, h, dpr } = this;
    ctx.setTransform(dpr, 0, 0, dpr, 0, 0);
    ctx.clearRect(0, 0, w, h);

    const padL = 34;
    const padR = 8;
    const padT = 4;
    const padB = 20;
    const pw = Math.max(10, w - padL - padR);
    const ph = Math.max(10, h - padT - padB);

    ctx.font = "11px system-ui, -apple-system, Segoe UI, sans-serif";
    ctx.fillStyle = "rgba(228,233,255,0.55)";
    ctx.textAlign = "center";
    ctx.textBaseline = "top";
    for (let s = 0; s <= this.windowS; s += 5) {
      const x = padL + pw - (s / this.windowS) * pw;
      ctx.fillText(s === 0 ? "teraz" : `−${s} s`, Math.min(Math.max(x, padL + 12), padL + pw - 14), padT + ph + 5);
    }

    ctx.save();
    ctx.beginPath();
    if (ctx.roundRect) ctx.roundRect(padL, padT, pw, ph, 10);
    else ctx.rect(padL, padT, pw, ph);
    ctx.clip();
    ctx.fillStyle = "rgba(255,255,255,0.035)";
    ctx.fillRect(padL, padT, pw, ph);

    if (this.rows && this.headBin !== null) {
      const src = this.sourceColumns();
      this.updateRange(src);
      const { rows, cols, acc, cnt } = this;
      const px = new Uint32Array(this.image.data.buffer);
      px.fill(0);
      const lo = this.lo ?? 0;
      const scale = 255 / Math.max(1, (this.hi ?? 255) - lo);
      for (let x = 0; x < cols; x++) {
        const c = src[x];
        if (c < 0) continue;
        const k = 1 / cnt[c];
        const base = c * rows;
        for (let r = 0; r < rows; r++) {
          const v = acc[base + r] * k;
          if (v <= 0) continue;
          let q = ((v - lo) * scale) | 0;
          q = q < 0 ? 0 : q > 255 ? 255 : q;
          // Podnośna 0 na dole
          px[(rows - 1 - r) * cols + x] = LUT[q];
        }
      }
      this.offCtx.putImageData(this.image, 0, 0);
      ctx.imageSmoothingEnabled = true;
      ctx.imageSmoothingQuality = "low";
      ctx.drawImage(this.off, 0, 0, cols, rows, padL, padT, pw, ph);
    }
    ctx.restore();

    // Opis osi Y: numery podnośnych
    if (this.rows) {
      ctx.textAlign = "right";
      ctx.textBaseline = "middle";
      ctx.fillStyle = "rgba(228,233,255,0.55)";
      ctx.fillText("0", padL - 6, padT + ph - 6);
      ctx.fillText(String(this.rows - 1), padL - 6, padT + 6);
      ctx.save();
      ctx.translate(10, padT + ph / 2);
      ctx.rotate(-Math.PI / 2);
      ctx.textAlign = "center";
      ctx.fillText("podnośna", 0, 0);
      ctx.restore();
    }
  }
}

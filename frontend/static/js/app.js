// Panel na żywo: połączenie SSE, stan, sterowanie. Rysowanie w jednej pętli rAF,
// uruchamianej tylko wtedy, gdy przyszły nowe dane.

import { Chart } from "./chart.js";
import { Spectrogram } from "./spectrogram.js";
import { EventLog } from "./log.js";

const $ = (id) => document.getElementById(id);

const TONE = { PUSTO: "empty", OBECNOSC_RUCH: "motion", OBECNOSC_BEZ_RUCHU: "static" };
const NAMES = { PUSTO: "Pusto", OBECNOSC_RUCH: "Ruch", OBECNOSC_BEZ_RUCHU: "Bez ruchu" };
const SUBS = {
  PUSTO: "Nikogo nie wykryto",
  OBECNOSC_RUCH: "Ktoś się porusza w pomieszczeniu",
  OBECNOSC_BEZ_RUCHU: "Ktoś jest w pomieszczeniu, ale się nie rusza",
};
const LABEL_INDEX = { PUSTO: 0, OBECNOSC_RUCH: 1, OBECNOSC_BEZ_RUCHU: 2 };
const KEYS = new Set(["k", "0", "1", "2"]);

const el = {
  state: $("state-title"),
  sub: $("state-sub"),
  progress: $("calib-progress"),
  progressFill: $("calib-fill"),
  motionVal: $("motion-val"),
  motionFill: $("motion-fill"),
  devVal: $("dev-val"),
  devFill: $("dev-fill"),
  chartOverlay: $("chart-overlay"),
  specOverlay: $("spec-overlay"),
  source: $("source-chip"),
  rec: $("rec-chip"),
  recLabel: $("rec-label"),
  conn: $("conn-chip"),
  connText: $("conn-text"),
  labels: $("labels"),
  labelHint: $("label-hint"),
  pps: $("t-pps"),
  rssi: $("t-rssi"),
  frames: $("t-frames"),
  lag: $("t-lag"),
  lagUnit: $("t-lag-unit"),
  calib: $("btn-calib"),
  showDevice: $("show-device"),
  logList: $("log-list"),
};

const chart = new Chart($("chart"), { windowS: 30 });
const spec = new Spectrogram($("spectrogram"), { windowS: 30 });
const log = new EventLog(el.logList);

let status = null;
let lastSeq = 0;
let lastEventSeq = 0;
let conn = "connecting";
let statusDirty = true;
let rafId = 0;
let pendingLabel = null;
let pendingLabelUntil = 0;

const nf0 = new Intl.NumberFormat("pl-PL", { maximumFractionDigits: 0 });
const nf1 = new Intl.NumberFormat("pl-PL", { minimumFractionDigits: 1, maximumFractionDigits: 1 });
const nf2 = new Intl.NumberFormat("pl-PL", { minimumFractionDigits: 2, maximumFractionDigits: 2 });
const fmt = (v, f) => (v == null || Number.isNaN(v) ? "—" : f.format(v));

// Zmiany DOM tylko, gdy wartość się różni
function setText(node, text) {
  if (node.textContent !== text) node.textContent = text;
}
function setAttr(node, name, value) {
  if (value == null) {
    if (node.hasAttribute(name)) node.removeAttribute(name);
  } else if (node.getAttribute(name) !== value) {
    node.setAttribute(name, value);
  }
}
function setHidden(node, hidden) {
  if (node.hidden !== hidden) node.hidden = hidden;
}
function setStyle(node, prop, value) {
  if (node.style[prop] !== value) node.style[prop] = value;
}

function schedule() {
  if (!rafId) rafId = requestAnimationFrame(render);
}

function render(ts) {
  rafId = 0;
  if (statusDirty) {
    statusDirty = false;
    applyStatus();
  }
  const more = chart.draw(ts);
  spec.draw();
  log.flush();
  if (more) schedule();
}

// ------------------------------------------------------------------ dane

function decode(b64) {
  const bin = atob(b64);
  const out = new Uint8Array(bin.length);
  for (let i = 0; i < bin.length; i++) out[i] = bin.charCodeAt(i);
  return out;
}

function ingestFrames(frames) {
  for (const f of frames) {
    const seq = f[0];
    if (seq <= lastSeq) continue; // duplikat (init i tick mogą się nakładać)
    lastSeq = seq;
    chart.push(f[1], f[2], f[3], f[4]);
    if (f[5]) spec.push(f[1], decode(f[5]));
  }
}

function onMessage(ev) {
  let msg;
  try {
    msg = JSON.parse(ev.data);
  } catch {
    return;
  }
  if (msg.type === "init") {
    lastSeq = 0;
    lastEventSeq = 0;
    chart.reset();
    spec.reset();
    log.reset();
  }
  if (msg.frames) ingestFrames(msg.frames);
  if (msg.events) {
    for (const e of msg.events) {
      if (e.seq <= lastEventSeq) continue;
      lastEventSeq = e.seq;
      log.add(e);
    }
  }
  if (msg.status) status = msg.status;
  statusDirty = true;
  schedule();
}

function setConn(next) {
  if (conn === next) return;
  conn = next;
  statusDirty = true;
  schedule();
}

function connect() {
  const es = new EventSource("/stream");
  es.onopen = () => setConn("ok");
  es.onmessage = onMessage;
  es.onerror = () => setConn("lost"); // EventSource sam ponawia połączenie
}

// ------------------------------------------------------------------ widok

function view(s) {
  if (!s) {
    return { tone: "idle", title: "Łączenie…", sub: "Czekam na dane z backendu" };
  }
  if (s.calibration) {
    const c = s.calibration;
    const waiting = c.phase === "czekam";
    return {
      tone: "calib",
      title: waiting ? "Opuść pokój" : "Kalibracja",
      sub: waiting
        ? `Pomiar pustego pokoju zacznie się za ${c.remaining} s`
        : `Pomiar pustego pokoju, zostało ${c.remaining} s`,
      progress: c.progress,
      overlay: "Kalibracja w toku",
    };
  }
  if (!s.has_data) {
    return { tone: "idle", title: "Czekam na dane", sub: "Brak ramek CSI z odbiornika" };
  }
  if (!s.calibrated) {
    return {
      tone: "idle",
      title: "Brak kalibracji",
      sub: "Gdy pokój będzie pusty, naciśnij K albo „Kalibruj”",
      overlay: "Brak kalibracji: naciśnij K",
    };
  }
  const st = s.state;
  return {
    tone: TONE[st] || "idle",
    title: NAMES[st] || st || "—",
    sub: SUBS[st] || "",
  };
}

function applyStatus() {
  const s = status;
  const v = view(s);
  if (document.body.dataset.tone !== v.tone) document.body.dataset.tone = v.tone;
  setText(el.state, v.title);
  let sub = v.sub;
  if (s && !s.running) sub = sub ? `${sub} · źródło danych zakończone` : "Źródło danych zakończone";
  setText(el.sub, sub);

  setHidden(el.progress, v.progress == null);
  if (v.progress != null) setStyle(el.progressFill, "transform", `scaleX(${v.progress})`);

  const live = s && s.calibrated && !s.calibration;
  const motion = live ? s.motion : null;
  const dev = live ? s.deviation : null;
  setText(el.motionVal, motion == null ? "—" : `${nf2.format(motion)}×`);
  setText(el.devVal, dev == null ? "—" : `${nf2.format(dev)}×`);
  setStyle(el.motionFill, "transform", `scaleX(${Math.min(1, (motion || 0) / 2)})`);
  setStyle(el.devFill, "transform", `scaleX(${Math.min(1, (dev || 0) / 2)})`);

  const overlay = live ? null : v.overlay || "Czekam na dane…";
  if (overlay) setText(el.chartOverlay, overlay);
  setHidden(el.chartOverlay, !overlay);
  setHidden(el.specOverlay, spec.hasData);

  // Górny pasek
  const source = s ? (s.source === "simulator" ? "symulator" : s.source || "źródło") : "—";
  setText(el.source, source);
  setHidden(el.rec, !(s && s.recording));
  setText(el.recLabel, s && s.label ? NAMES[s.label] || s.label : "—");
  let connState = conn;
  let connText = { ok: "Połączono", connecting: "Łączenie…", lost: "Brak połączenia, ponawiam…" }[conn];
  if (conn === "ok" && s && !s.running) {
    connState = "ended";
    connText = "Źródło zakończone";
  }
  setAttr(el.conn, "data-conn", connState);
  setText(el.connText, connText);

  // Etykieta (z chwilowym podglądem po kliknięciu, zanim potwierdzi backend)
  let label = s ? s.label : null;
  if (pendingLabel && performance.now() < pendingLabelUntil && label !== pendingLabel) label = pendingLabel;
  else pendingLabel = null;
  const index = label in LABEL_INDEX ? String(LABEL_INDEX[label]) : null;
  setAttr(el.labels, "data-index", index);
  for (const btn of el.labels.querySelectorAll("button")) {
    setAttr(btn, "aria-checked", btn.dataset.key === index ? "true" : "false");
  }
  setHidden(el.labelHint, !!(s && s.recording));

  // Telemetria
  setText(el.pps, fmt(s && s.pps, nf1));
  setText(el.rssi, fmt(s && s.rssi, nf0));
  setText(el.frames, fmt(s && s.n_frames, nf0));
  // Backend zgłasza opóźnienie tylko po przekroczeniu progu, więc brak zgłoszenia = w normie
  const lagActive = !!(s && s.lag_active);
  setText(el.lag, !s || !s.has_data ? "—" : lagActive ? nf1.format(s.lag_s) : "w normie");
  setText(el.lagUnit, lagActive ? "s" : "");
  el.lag.parentElement.classList.toggle("is-warn", lagActive);
}

// -------------------------------------------------------------- sterowanie

function press(node) {
  if (!node) return;
  node.classList.add("is-pressed");
  setTimeout(() => node.classList.remove("is-pressed"), 160);
}

async function sendKey(key) {
  press(document.querySelector(`[data-key="${key}"]`));
  if (key !== "k") {
    pendingLabel = Object.keys(LABEL_INDEX).find((name) => String(LABEL_INDEX[name]) === key);
    pendingLabelUntil = performance.now() + 1500;
    statusDirty = true;
    schedule();
  }
  try {
    const res = await fetch("/api/key", {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ key }),
    });
    if (!res.ok) throw new Error(`HTTP ${res.status}`);
  } catch (err) {
    pendingLabel = null;
    log.add({ t: Date.now() / 1000, level: "error", text: `Nie udało się wysłać komendy: ${err.message}` });
    statusDirty = true;
    schedule();
  }
}

el.calib.addEventListener("click", () => sendKey("k"));
el.labels.addEventListener("click", (e) => {
  const btn = e.target.closest("button[data-key]");
  if (btn) sendKey(btn.dataset.key);
});
el.showDevice.addEventListener("change", () => {
  el.logList.classList.toggle("show-device", el.showDevice.checked);
});

document.addEventListener("keydown", (e) => {
  if (e.ctrlKey || e.metaKey || e.altKey || e.repeat) return;
  const t = e.target;
  if (t && (t.tagName === "INPUT" || t.tagName === "TEXTAREA" || t.isContentEditable)) return;
  const key = e.key.toLowerCase();
  if (!KEYS.has(key)) return;
  e.preventDefault();
  sendKey(key);
});

connect();
schedule();

//! Most miedzy potokiem wifi_sensing a przegladarka.
//!
//! Zbiera dane z potoku bez zmieniania backendu:
//! - obserwator ramek (`Pipeline::add_observer`): czas, wyniki detektora, surowe amplitudy,
//! - odbiorca szyny zdarzen (`EventBus::subscribe`): wpisy do logu,
//! - migawka potoku (`PipelineHandle::snapshot`): kalibracja, nagrywanie, etykieta, RSSI.
//!
//! `observe` i `on_event` sa wolane z watku przetwarzania, wiec robia tylko
//! dopisanie do ograniczonego bufora. Wiadomosci JSON buduje watek nadawcy
//! (`init_message`, `next_update`).

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

use base64::Engine;
use serde_json::{json, Map, Value};
use wifi_sensing::model::{
    calibration_progress, label_keys_json, Event, EventData, Observation, Snapshot, State, LABEL_KEYS,
    PHASE_WAITING, PRESENCE,
};
use wifi_sensing::pipeline::PipelineHandle;

use crate::util::py_round;

/// Detektor, ktorego stan pokazuje panel.
pub const DETECTOR: &str = PRESENCE;
/// Ile sekund historii dostaje nowy klient.
pub const WINDOW_S: f64 = 30.0;
pub const MAX_FRAMES: usize = 6000;
pub const MAX_EVENTS: usize = 400;
pub const INIT_EVENTS: usize = 120;
/// Okno liczenia tempa pakietow (s).
const RATE_SPAN_S: f64 = 2.0;

/// To, co panel czyta z potoku z innego watku (w testach atrapa).
pub trait PipelineView: Send + Sync {
    fn snapshot(&self) -> Option<Arc<Snapshot>>;
    /// Czas backendu (zrodla), nigdy zegar przegladarki.
    fn clock(&self) -> f64;
    /// Czy zrodlo jeszcze dziala.
    fn running(&self) -> bool {
        true
    }
}

impl PipelineView for PipelineHandle {
    fn snapshot(&self) -> Option<Arc<Snapshot>> {
        PipelineHandle::snapshot(self)
    }
    fn clock(&self) -> f64 {
        PipelineHandle::clock(self)
    }
    fn running(&self) -> bool {
        PipelineHandle::running(self)
    }
}

/// Kod stanu w wiadomosciach = cyfra klawisza etykiety (0 pusto, 1 ruch, 2 bez ruchu).
pub fn state_code(state: State) -> Option<u8> {
    LABEL_KEYS
        .iter()
        .find(|(_, s)| *s == state)
        .and_then(|(key, _)| key.parse().ok())
}

/// Nazwa stanu do logu (Pusto / Ruch / Bez ruchu), inne bez zmian.
pub fn pretty_state(value: &str) -> String {
    match value {
        "PUSTO" => "Pusto".to_string(),
        "OBECNOSC_RUCH" => "Ruch".to_string(),
        "OBECNOSC_BEZ_RUCHU" => "Bez ruchu".to_string(),
        other => other.to_string(),
    }
}

/// Liczba do JSON: zaokraglona, null zamiast NaN/inf/braku.
fn num(value: Option<f64>, digits: usize) -> Value {
    match value {
        Some(v) if v.is_finite() => json!(py_round(v, digits)),
        _ => Value::Null,
    }
}

/// Liczba do tekstu logu ("?" zamiast braku), jak `_fmt` w bridge.py.
fn fmt(value: Option<f64>, digits: usize) -> String {
    match value {
        Some(v) if v.is_finite() => format!("{:.*}", digits, py_round(v, digits)),
        _ => "?".to_string(),
    }
}

/// Wartosc JSON jak Python `str()` (do tekstu logu).
fn py_str(value: &Value) -> String {
    match value {
        Value::Null => "None".to_string(),
        Value::Bool(true) => "True".to_string(),
        Value::Bool(false) => "False".to_string(),
        Value::String(s) => s.clone(),
        other => other.to_string(),
    }
}

/// Amplitudy -> base64 z uint8 (amplituda z int8 I/Q miesci sie w 0..181).
pub fn encode_amplitudes(amplitudes: &[f64]) -> String {
    if amplitudes.is_empty() {
        return String::new();
    }
    let bytes: Vec<u8> = amplitudes
        .iter()
        .map(|&a| {
            let a = if a.is_nan() {
                0.0
            } else if a == f64::INFINITY {
                255.0
            } else if a == f64::NEG_INFINITY {
                0.0
            } else {
                a
            };
            a.round_ties_even().clamp(0.0, 255.0) as u8
        })
        .collect();
    base64::engine::general_purpose::STANDARD.encode(bytes)
}

/// Zdarzenie szyny -> (poziom, tekst) do logu albo None (pomijane).
pub fn describe_event(event: &Event) -> Option<(&'static str, String)> {
    match &event.data {
        EventData::StateChange { previous, state, motion_score, deviation_score, .. } => {
            let text = format!(
                "{} → {} (ruch {}× progu, odchylenie {}× progu)",
                pretty_state(previous.as_str()),
                pretty_state(state.as_str()),
                fmt(Some(*motion_score), 2),
                fmt(Some(*deviation_score), 2)
            );
            if event.is_alarm() {
                Some(("alarm", format!("Alarm: wykryto obecność. {text}")))
            } else {
                Some(("state", text))
            }
        }
        EventData::CalibrationStarted { ignored: true, .. } => None,
        EventData::CalibrationStarted { delay_s, duration_s, .. } => Some((
            "calib",
            format!(
                "Kalibracja: opuść pomieszczenie. Za {} s zacznie się {}-sekundowy pomiar pustego pokoju.",
                fmt(Some(*delay_s), 0),
                fmt(Some(*duration_s), 0)
            ),
        )),
        EventData::CalibrationFinished { calibration, file, .. } => {
            let empty = Map::new();
            let ctx = calibration.context.as_object().unwrap_or(&empty);
            let n_frames = ctx.get("n_frames").map(py_str).unwrap_or_else(|| "?".to_string());
            let rate = ctx.get("rate").and_then(Value::as_f64);
            let mut text = format!(
                "Kalibracja zakończona: {n_frames} pakietów, {} pakietów/s. Wykrywanie aktywne.",
                fmt(rate, 1)
            );
            if let Some(file) = file.as_deref().filter(|f| !f.is_empty()) {
                text.push_str(&format!(" Zapisano: {file}"));
            }
            Some(("ok", text))
        }
        EventData::CalibrationFailed { reason, .. } => Some((
            "error",
            format!("Kalibracja nieudana: {reason}. Naciśnij K, aby spróbować ponownie."),
        )),
        EventData::CalibrationLoaded { path, .. } => {
            Some(("ok", format!("Wczytano kalibrację: {}", path.as_deref().unwrap_or("None"))))
        }
        EventData::Label { label, changed, recorded, .. } => {
            let mut text = format!("Etykieta: {}", pretty_state(label));
            if !recorded {
                text.push_str(" (nagrywanie wyłączone, nie zostanie zapisana)");
            } else if !changed {
                text.push_str(" (bez zmiany)");
            }
            Some(("label", text))
        }
        EventData::SerialLag { lag_s, active: true } => Some((
            "warn",
            format!("Program nie nadąża za odbiornikiem: dane spóźnione o {} s względem ESP32.", fmt(Some(*lag_s), 1)),
        )),
        EventData::SerialLag { lag_s, active: false } => {
            Some(("ok", format!("Opóźnienie odbioru wróciło do normy ({} s).", fmt(Some(*lag_s), 1))))
        }
        EventData::ParseError { error, .. } => Some(("warn", format!("Błąd parsowania CSI: {error}"))),
        EventData::DeviceLog { line } => Some(("device", format!("ESP32: {line}"))),
        EventData::RecordedMark { .. } | EventData::Custom { .. } => None,
    }
}

struct FrameRow {
    seq: u64,
    t: f64,
    accepted: bool,
    motion: Option<f64>,
    deviation: Option<f64>,
    state: Option<State>,
    amplitudes: Arc<Vec<f64>>,
}

struct EventRow {
    seq: u64,
    t: f64,
    kind: String,
    level: &'static str,
    text: String,
}

#[derive(Default)]
struct Buffers {
    frames: VecDeque<FrameRow>,
    events: VecDeque<EventRow>,
    frame_seq: u64,
    event_seq: u64,
    /// ostatnie zgloszone opoznienie odbioru (zdarzenie serial_lag)
    lag_s: Option<f64>,
    /// true = ostrzezenie trwa
    lag_active: bool,
    // Stan nadawcy: co juz wyslano
    sent_frame: u64,
    sent_event: u64,
}

#[derive(Default)]
struct SenderState {
    last_status: Option<Value>,
    rate_times: VecDeque<f64>,
}

/// Bufory danych dla panelu i budowa wiadomosci.
pub struct Bridge {
    view: Arc<dyn PipelineView>,
    source_id: String,
    detector: String,
    window_s: f64,
    max_frames: usize,
    max_events: usize,
    init_events: usize,
    buffers: Mutex<Buffers>,
    sender: Mutex<SenderState>,
}

impl Bridge {
    /// `view`: potok (PipelineHandle albo atrapa), `source_id`: opis zrodla w panelu.
    pub fn new(view: Arc<dyn PipelineView>, source_id: impl Into<String>) -> Bridge {
        Bridge {
            view,
            source_id: source_id.into(),
            detector: DETECTOR.to_string(),
            window_s: WINDOW_S,
            max_frames: MAX_FRAMES,
            max_events: MAX_EVENTS,
            init_events: INIT_EVENTS,
            buffers: Mutex::new(Buffers::default()),
            sender: Mutex::new(SenderState::default()),
        }
    }

    /// Ile sekund historii dostaje nowy klient.
    pub fn with_window(mut self, window_s: f64) -> Bridge {
        self.window_s = window_s;
        self
    }

    // ------------------------------------------------ watek przetwarzania

    /// Obserwator ramek potoku: tylko dopisanie do bufora.
    pub fn observe(&self, obs: &Observation) {
        let info = obs.detectors.get(&self.detector);
        let mut b = self.buffers.lock().unwrap();
        b.frame_seq += 1;
        let row = FrameRow {
            seq: b.frame_seq,
            t: obs.frame.time,
            accepted: obs.accepted,
            motion: info.map(|s| s.motion_score),
            deviation: info.map(|s| s.deviation_score),
            state: info.map(|s| s.state),
            amplitudes: obs.frame.amplitudes.clone(),
        };
        b.frames.push_back(row);
        if b.frames.len() > self.max_frames {
            b.frames.pop_front();
        }
    }

    /// Odbiorca szyny zdarzen: wpis do logu (bez I/O).
    pub fn on_event(&self, event: &Event) {
        let described = describe_event(event);
        let mut b = self.buffers.lock().unwrap();
        if let EventData::SerialLag { lag_s, active } = event.data {
            b.lag_s = Some(lag_s);
            b.lag_active = active;
        }
        let Some((level, text)) = described else {
            return;
        };
        b.event_seq += 1;
        let row = EventRow { seq: b.event_seq, t: event.time, kind: event.kind().to_string(), level, text };
        b.events.push_back(row);
        if b.events.len() > self.max_events {
            b.events.pop_front();
        }
    }

    // ------------------------------------------------------ watek nadawcy

    /// Pelny stan dla nowego klienta: ostatnie `window_s` s ramek i ostatnie zdarzenia.
    pub fn init_message(&self) -> Value {
        let (frames, events) = {
            let b = self.buffers.lock().unwrap();
            let mut frames = Vec::new();
            if let Some(last) = b.frames.back() {
                let t_end = last.t;
                for row in b.frames.iter().rev() {
                    if row.t < t_end - self.window_s {
                        break;
                    }
                    frames.push(encode_frame(row));
                }
                frames.reverse();
            }
            let skip = b.events.len().saturating_sub(self.init_events);
            let events: Vec<Value> = b.events.iter().skip(skip).map(encode_event).collect();
            (frames, events)
        };
        let states: Map<String, Value> = LABEL_KEYS
            .iter()
            .map(|(key, state)| (key.to_string(), Value::String(state.as_str().to_string())))
            .collect();
        json!({
            "type": "init",
            "config": {
                "window_s": self.window_s,
                "detector": self.detector,
                "label_keys": label_keys_json(),
                "states": states,
            },
            "frames": frames,
            "events": events,
            "status": self.status(),
        })
    }

    /// Przyrost od poprzedniego wywolania: nowe ramki, nowe zdarzenia i status,
    /// gdy sie zmienil. None = nic nowego. Wolac tylko z jednego watku.
    pub fn next_update(&self) -> Option<Value> {
        let (frame_times, frames, events) = {
            let mut b = self.buffers.lock().unwrap();
            let n_frames = (b.frame_seq - b.sent_frame) as usize;
            let skip = b.frames.len().saturating_sub(n_frames);
            let times: Vec<f64> = b.frames.iter().skip(skip).map(|r| r.t).collect();
            let frames: Vec<Value> = b.frames.iter().skip(skip).map(encode_frame).collect();
            let n_events = (b.event_seq - b.sent_event) as usize;
            let skip = b.events.len().saturating_sub(n_events);
            let events: Vec<Value> = b.events.iter().skip(skip).map(encode_event).collect();
            b.sent_frame = b.frame_seq;
            b.sent_event = b.event_seq;
            (times, frames, events)
        };

        let mut sender = self.sender.lock().unwrap();
        for t in frame_times {
            note_rate(&mut sender.rate_times, t);
        }
        let status = self.build_status(rate(&sender.rate_times));
        let status_changed = sender.last_status.as_ref() != Some(&status);
        sender.last_status = Some(status.clone());
        drop(sender);

        if frames.is_empty() && events.is_empty() && !status_changed {
            return None;
        }
        let mut message = Map::new();
        message.insert("type".into(), json!("tick"));
        if !frames.is_empty() {
            message.insert("frames".into(), Value::Array(frames));
        }
        if !events.is_empty() {
            message.insert("events".into(), Value::Array(events));
        }
        if status_changed {
            message.insert("status".into(), status);
        }
        Some(Value::Object(message))
    }

    /// Stan panelu z migawki potoku (czas zawsze z backendu).
    pub fn status(&self) -> Value {
        let pps = rate(&self.sender.lock().unwrap().rate_times);
        self.build_status(pps)
    }

    fn build_status(&self, pps: Option<f64>) -> Value {
        let snap = self.view.snapshot();
        let now = self.view.clock();
        let snap = snap.as_deref();
        let mut calibration = Value::Null;
        if let (Some((phase, remaining)), Some(s)) = (calibration_progress(snap, now), snap) {
            if let Some((started, collect_from, ends_at)) = s.calibration_run {
                let (total, done) = if phase == PHASE_WAITING {
                    (collect_from - started, now - started)
                } else {
                    (ends_at - collect_from, now - collect_from)
                };
                let fraction = if total <= 0.0 { 1.0 } else { (done / total).clamp(0.0, 1.0) };
                calibration = json!({
                    "phase": phase,
                    "remaining": remaining.round_ties_even() as i64,
                    "progress": py_round(fraction, 3),
                });
            }
        }
        let info = snap.and_then(|s| s.detectors.get(&self.detector)).map(|d| d.snapshot);
        let (lag_s, lag_active) = {
            let b = self.buffers.lock().unwrap();
            (b.lag_s, b.lag_active)
        };
        json!({
            "source": self.source_id,
            "running": self.view.running(),
            "has_data": snap.is_some_and(|s| s.n_frames > 0),
            "calibrated": snap.is_some_and(|s| s.calibrated),
            "calibration": calibration,
            "recording": snap.is_some_and(|s| s.recording),
            "label": snap.and_then(|s| s.label.clone()),
            "state": info.map(|i| i.state.as_str()),
            "motion": num(info.map(|i| i.motion_score), 2),
            "deviation": num(info.map(|i| i.deviation_score), 2),
            "rssi": snap.and_then(|s| s.last_rssi),
            "n_frames": snap.map_or(0, |s| s.n_frames),
            "pps": pps,
            "lag_s": num(lag_s, 1),
            "lag_active": lag_active,
        })
    }
}

fn note_rate(times: &mut VecDeque<f64>, t: f64) {
    times.push_back(t);
    while times.front().is_some_and(|&first| first < t - RATE_SPAN_S) {
        times.pop_front();
    }
}

fn rate(times: &VecDeque<f64>) -> Option<f64> {
    let (first, last) = (*times.front()?, *times.back()?);
    if times.len() < 2 || last <= first {
        return None;
    }
    Some(py_round((times.len() - 1) as f64 / (last - first), 1))
}

fn encode_frame(row: &FrameRow) -> Value {
    json!([
        row.seq,
        py_round(row.t, 3),
        if row.accepted { num(row.motion, 3) } else { Value::Null },
        if row.accepted { num(row.deviation, 3) } else { Value::Null },
        row.state.and_then(state_code),
        encode_amplitudes(&row.amplitudes),
    ])
}

fn encode_event(row: &EventRow) -> Value {
    json!({"seq": row.seq, "t": py_round(row.t, 3), "kind": row.kind, "level": row.level, "text": row.text})
}

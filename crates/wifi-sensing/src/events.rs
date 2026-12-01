//! Szyna zdarzen i odbiorcy.
//!
//! Potok, filtry i detektory tylko zwracaja zdarzenia. Wszystko, co robi I/O,
//! jest odbiorca szyny: konsola, pliki JSON w zdarzenia/, alarm, znaczniki w
//! nagraniu, zapis kalibracji w kalibracje/, a do oceny `Trace`. Odbiorcy
//! dzialaja w watku przetwarzania, w kolejnosci subskrypcji.
//!
//! Zdarzenia potoku (sender "pipeline"): label, calibration_started,
//! calibration_finished (CalibrationFileSink dopisuje "file"), calibration_failed,
//! calibration_loaded, parse_error, device_log, serial_lag. Z odtwarzanego
//! nagrania (sender "recording"): recorded_mark. Detektor obecnosci (sender
//! "presence"): state_change.

use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use serde_json::{json, Map, Value};

use crate::formats::{self, RecordingWriter};
use crate::model::{CalibrationFile, Event, EventData, Frame, Observation, State, PIPELINE, PRESENCE, RECORDING};
use crate::pipeline::Pipeline;
use crate::Log;

/// Kontekst potoku dostepny dla odbiorcow w chwili zdarzenia
/// (JsonEventSink zapisuje ostatnie ramki i biezaca etykiete).
pub struct BusContext<'a> {
    pub recent_frames: &'a VecDeque<Frame>,
    pub label: Option<&'a str>,
}

impl BusContext<'_> {
    /// Kontekst bez ramek (testy, zdarzenia spoza potoku).
    pub fn empty() -> BusContext<'static> {
        static EMPTY: VecDeque<Frame> = VecDeque::new();
        BusContext { recent_frames: &EMPTY, label: None }
    }
}

/// Odbiorca szyny. Err na zywo jest wypisywany (reszta dziala dalej), a w trybie
/// strict (testy, ocena) przerywa program.
pub trait Sink: Send {
    fn handle(&mut self, event: &mut Event, ctx: &BusContext<'_>) -> Result<(), String>;
}

impl<F> Sink for F
where
    F: FnMut(&mut Event) + Send,
{
    fn handle(&mut self, event: &mut Event, _ctx: &BusContext<'_>) -> Result<(), String> {
        self(event);
        Ok(())
    }
}

/// Rozsyla zdarzenia do odbiorcow.
///
/// strict=true: blad odbiorcy konczy program (panic) - testy i ocena.
/// strict=false: blad jest wypisywany, a reszta dziala dalej (na zywo).
pub struct EventBus {
    strict: bool,
    log: Log,
    sinks: Vec<Box<dyn Sink>>,
}

impl EventBus {
    pub fn new(strict: bool, log: Log) -> EventBus {
        EventBus { strict, log, sinks: Vec::new() }
    }

    /// Szyna dla testow i oceny (strict, bledy na stderr).
    pub fn strict() -> EventBus {
        EventBus::new(true, Arc::new(|msg: &str| eprintln!("{msg}")))
    }

    pub fn subscribe(&mut self, sink: Box<dyn Sink>) {
        self.sinks.push(sink);
    }

    pub fn publish(&mut self, mut event: Event, ctx: &BusContext<'_>) {
        for sink in self.sinks.iter_mut() {
            if let Err(e) = sink.handle(&mut event, ctx) {
                if self.strict {
                    panic!("[BLAD] odbiorca zdarzen: {e}");
                }
                (self.log)(&format!("[BLAD] odbiorca zdarzen: {e}"));
            }
        }
    }
}

// ------------------------------------------------------------ pomocnicze

/// Godzina zdarzenia (czas lokalny), np. "14:03:12".
pub fn clock_text(t: f64) -> String {
    formats::local_datetime(t).format("%H:%M:%S").to_string()
}

/// Znacznik do nazw plikow: 20261201_140312 (ms=true: 20261201_140312_123).
pub fn file_stamp(t: f64, ms: bool) -> String {
    let dt = formats::local_datetime(t);
    if ms {
        let micros = dt.format("%f").to_string(); // nanosekundy (9 cyfr)
        format!("{}_{}", dt.format("%Y%m%d_%H%M%S"), &micros[..3.min(micros.len())])
    } else {
        dt.format("%Y%m%d_%H%M%S").to_string()
    }
}

/// "PUSTO -> OBECNOSC_RUCH (ruch 2.10x progu, odchylenie 0.50x progu)"
pub fn state_message(previous: State, state: State, motion_score: f64, deviation_score: f64) -> String {
    format!(
        "{previous} -> {state} (ruch {motion_score:.2}x progu, odchylenie {deviation_score:.2}x progu)"
    )
}

/// Nazwa detektora w komunikatach konsoli.
fn console_tag(sender: &str) -> String {
    if sender == PRESENCE {
        "OBECNOSC".to_string()
    } else {
        sender.to_uppercase()
    }
}

/// Wspolne miejsce na nagrywanie (ustawiane po subskrypcji, np. przez Monitor::start_recording).
pub type RecorderSlot = Arc<Mutex<Option<Arc<RecordingWriter>>>>;

// --------------------------------------------------------------- odbiorcy

/// Komunikaty w konsoli.
pub struct ConsoleSink {
    log: Log,
}

impl ConsoleSink {
    pub fn new(log: Log) -> ConsoleSink {
        ConsoleSink { log }
    }
}

impl Sink for ConsoleSink {
    fn handle(&mut self, e: &mut Event, _ctx: &BusContext<'_>) -> Result<(), String> {
        let log = &self.log;
        match &e.data {
            EventData::CalibrationStarted { delay_s, duration_s, ignored, .. } => {
                if !ignored {
                    log(&format!(
                        "[KALIBRACJA] Opusc pomieszczenie! Za {delay_s:.0} s rozpocznie sie \
                         {duration_s:.0}-sekundowy pomiar pustego pokoju"
                    ));
                }
            }
            EventData::CalibrationFinished { calibration, summary, file } => {
                let n = calibration.context.get("n_frames").map_or("None".to_string(), |v| v.to_string());
                let rate = calibration.context.get("rate").and_then(Value::as_f64).unwrap_or(0.0);
                log(&format!("[KALIBRACJA] Zakonczona: {n} pakietow, {rate:.1} pakietow/s"));
                for (name, text) in summary {
                    log(&format!("[KALIBRACJA] {name}: {text}"));
                }
                if let Some(file) = file {
                    log(&format!("[KALIBRACJA] Zapisano w {file}"));
                }
                log("[KALIBRACJA] Wykrywanie aktywne");
            }
            EventData::CalibrationFailed { reason, .. } => {
                log(&format!("[BLAD KALIBRACJI] {reason}"));
                log("Nacisnij K w panelu, aby sprobowac ponownie");
            }
            EventData::CalibrationLoaded { path, .. } => {
                log(&format!("[KALIBRACJA] Wczytano {}", path.as_deref().unwrap_or("None")));
            }
            EventData::Label { label, changed, recorded, .. } => {
                if *recorded {
                    let unchanged = if *changed { "" } else { " (bez zmiany)" };
                    log(&format!("[ETYKIETA {}] {label}{unchanged}", clock_text(e.time)));
                } else {
                    log(&format!("[ETYKIETA] {label} (nagrywanie wylaczone - nie zostanie zapisana)"));
                }
            }
            EventData::StateChange { previous, state, motion_score, deviation_score, .. } => {
                if !e.is_alarm() {
                    log(&format!(
                        "[{} {}] {}",
                        console_tag(&e.sender),
                        clock_text(e.time),
                        state_message(*previous, *state, *motion_score, *deviation_score)
                    ));
                }
            }
            EventData::ParseError { error, line } => {
                let short: String = line.chars().take(50).collect();
                log(&format!("[UWAGA] Blad parsowania CSI: {error}, linia: {short}..."));
            }
            EventData::DeviceLog { line } => log(&format!("[ESP32] {line}")),
            EventData::SerialLag { lag_s, active } => {
                if *active {
                    log(&format!(
                        "[UWAGA] Program nie nadaza za odbiornikiem: dane sa spoznione o {lag_s:.1} s \
                         wzgledem ESP32, wiec stan i etykiety sa przesuniete w czasie. Odciaz komputer \
                         (np. --no-gui)."
                    ));
                } else {
                    log(&format!("[OK] Opoznienie odbioru wrocilo do normy ({lag_s:.1} s)"));
                }
            }
            _ => {}
        }
        Ok(())
    }
}

/// Pierwsza ramka i statystyka co `stats_every` ramek (obserwator ramek).
pub struct ConsoleStats {
    log: Log,
    stats_every: u64,
    first_frame_time: Option<f64>,
    frames: u64,
}

impl ConsoleStats {
    pub fn new(log: Log, stats_every: u64) -> ConsoleStats {
        ConsoleStats { log, stats_every: stats_every.max(1), first_frame_time: None, frames: 0 }
    }

    pub fn observe(&mut self, obs: &Observation) {
        self.frames += 1;
        match self.first_frame_time {
            None => {
                self.first_frame_time = Some(obs.time());
                (self.log)(&format!(
                    "[OK] Odebrano pierwszy pakiet CSI (czas ESP32: {} ms, podnosnych: {})",
                    obs.frame.esp_ms,
                    obs.frame.amplitudes.len()
                ));
            }
            Some(first) if self.frames.is_multiple_of(self.stats_every) => {
                let elapsed = obs.time() - first;
                let rate = if elapsed > 0.0 { self.frames as f64 / elapsed } else { 0.0 };
                (self.log)(&format!("[STAT] Odebrano {} pakietow, predkosc: {rate:.1} pakietow/s", self.frames));
            }
            _ => {}
        }
    }
}

/// Alarm przy przejsciu z PUSTO do obecnosci. Tu mozna dodac SMS, push albo
/// bota Telegram (jako osobny odbiorca).
pub struct AlarmSink {
    log: Log,
}

impl AlarmSink {
    pub fn new(log: Log) -> AlarmSink {
        AlarmSink { log }
    }
}

impl Sink for AlarmSink {
    fn handle(&mut self, e: &mut Event, _ctx: &BusContext<'_>) -> Result<(), String> {
        if let EventData::StateChange { previous, state, motion_score, deviation_score, .. } = &e.data {
            if e.is_alarm() {
                (self.log)(&format!(
                    "[ALARM {}] Wykryto obecnosc w pomieszczeniu! {}",
                    clock_text(e.time),
                    state_message(*previous, *state, *motion_score, *deviation_score)
                ));
            }
        }
        Ok(())
    }
}

fn frame_record(frame: &Frame) -> Value {
    let active: Vec<f64> = frame.amplitudes.iter().copied().filter(|a| *a > 0.0).collect();
    let mean = if active.is_empty() { 0.0 } else { crate::numeric::mean(&active) };
    json!({
        "timestamp": frame.esp_ms,
        "csi_raw": *frame.values,
        "amplitudes": *frame.amplitudes,
        "mean_amplitude": mean,
        "received_at": formats::iso_from_timestamp(frame.time),
    })
}

/// Zapisuje zdarzenia detektorow (state_change) do zdarzenia/event_<typ>_<czas>.json
/// razem z ostatnimi ramkami (okno detektora) i biezaca etykieta.
pub struct JsonEventSink {
    events_dir: PathBuf,
    log: Log,
}

impl JsonEventSink {
    pub fn new(events_dir: impl Into<PathBuf>, log: Log) -> JsonEventSink {
        JsonEventSink { events_dir: events_dir.into(), log }
    }
}

impl Sink for JsonEventSink {
    fn handle(&mut self, e: &mut Event, ctx: &BusContext<'_>) -> Result<(), String> {
        if e.kind() != "state_change" || e.sender == PIPELINE || e.sender == RECORDING {
            return Ok(());
        }
        let mut record = Map::new();
        let (event_type, window) = match &e.data {
            EventData::StateChange { previous, state, motion_score, deviation_score, window } if e.sender == PRESENCE => {
                let t = format!("obecnosc_{}", state.as_str().to_lowercase());
                record.insert("event_type".into(), json!(t));
                record.insert("saved_at".into(), json!(formats::iso_now()));
                record.insert("time".into(), json!(e.time));
                record.insert("previous_state".into(), json!(previous.as_str()));
                record.insert("state".into(), json!(state.as_str()));
                record.insert("motion_score".into(), json!(motion_score));
                record.insert("deviation_score".into(), json!(deviation_score));
                (t, *window)
            }
            _ => {
                let t = format!("{}_{}", e.sender, e.kind());
                let data = e.data_json();
                let window = data.get("window").and_then(Value::as_u64).unwrap_or(0) as usize;
                record.insert("event_type".into(), json!(t));
                record.insert("saved_at".into(), json!(formats::iso_now()));
                record.insert("time".into(), json!(e.time));
                record.insert("sender".into(), json!(e.sender));
                record.insert("kind".into(), json!(e.kind()));
                record.insert("details".into(), data);
                (t, window)
            }
        };
        let window = if window == 0 { 10 } else { window };
        let skip = ctx.recent_frames.len().saturating_sub(window);
        let frames: Vec<Value> = ctx.recent_frames.iter().skip(skip).map(frame_record).collect();
        record.insert("label".into(), json!(ctx.label));
        record.insert("data".into(), Value::Array(frames));

        std::fs::create_dir_all(&self.events_dir).map_err(|err| err.to_string())?;
        let path = self.events_dir.join(format!("event_{event_type}_{}.json", file_stamp(e.time, true)));
        let text = serde_json::to_string_pretty(&Value::Object(record)).map_err(|err| err.to_string())?;
        std::fs::write(&path, text).map_err(|err| format!("{}: {err}", path.display()))?;
        (self.log)(&format!("[ZAPIS] Dane zdarzenia zapisano w {}", path.display()));
        Ok(())
    }
}

/// Zapisuje kazda zakonczona kalibracje do kalibracje/kalibracja_<czas>.json
/// i dopisuje sciezke do zdarzenia.
pub struct CalibrationFileSink {
    calibration_dir: PathBuf,
}

impl CalibrationFileSink {
    pub fn new(calibration_dir: impl Into<PathBuf>) -> CalibrationFileSink {
        CalibrationFileSink { calibration_dir: calibration_dir.into() }
    }
}

impl Sink for CalibrationFileSink {
    fn handle(&mut self, e: &mut Event, _ctx: &BusContext<'_>) -> Result<(), String> {
        let t = e.time;
        if let EventData::CalibrationFinished { calibration, file, .. } = &mut e.data {
            let path = self.calibration_dir.join(format!("kalibracja_{}.json", file_stamp(t, false)));
            formats::write_calibration(&path, calibration).map_err(|err| format!("{}: {err}", path.display()))?;
            *file = Some(path.display().to_string());
        }
        Ok(())
    }
}

/// Zapisuje do nagrania znaczniki wyjsciowe: KALIBRACJA_KONIEC, KALIBRACJA_BLAD,
/// STAN (detektor obecnosci) i ZDARZENIE (inne detektory). Subskrybowac PO
/// CalibrationFileSink (potrzebuje sciezki pliku).
pub struct RecordingMarkSink {
    recorder: RecorderSlot,
}

impl RecordingMarkSink {
    pub fn new(recorder: RecorderSlot) -> RecordingMarkSink {
        RecordingMarkSink { recorder }
    }
}

impl Sink for RecordingMarkSink {
    fn handle(&mut self, e: &mut Event, _ctx: &BusContext<'_>) -> Result<(), String> {
        let rec = self.recorder.lock().unwrap_or_else(|p| p.into_inner()).clone();
        let Some(rec) = rec else {
            return Ok(());
        };
        if e.sender == RECORDING {
            return Ok(());
        }
        let t = Some(e.time);
        match &e.data {
            EventData::CalibrationFinished { calibration, file, .. } => {
                let empty = Value::Object(Map::new());
                let presence = calibration.detectors.get(PRESENCE).unwrap_or(&empty);
                let d = json!({
                    "plik": file,
                    "prog_ruchu": presence.get("motion_threshold"),
                    "prog_odchylenia": presence.get("deviation_threshold"),
                    "okno": presence.get("window"),
                    "pakiety_na_s": calibration.context.get("rate"),
                });
                rec.mark(formats::MARK_CALIBRATION_END, Some(&d), t);
            }
            EventData::CalibrationFailed { reason, .. } => {
                rec.mark(formats::MARK_CALIBRATION_ERROR, Some(&json!({"opis": reason})), t);
            }
            EventData::StateChange { previous, state, motion_score, deviation_score, .. } if e.sender == PRESENCE => {
                let d = json!({
                    "poprzedni": previous.as_str(),
                    "stan": state.as_str(),
                    "wynik_ruchu": motion_score,
                    "wynik_odchylenia": deviation_score,
                });
                rec.mark(formats::MARK_STATE, Some(&d), t);
            }
            _ if e.sender != PIPELINE => {
                let d = json!({"nadawca": e.sender, "typ": e.kind(), "dane": e.data_json()});
                rec.mark(formats::MARK_EVENT, Some(&d), t);
            }
            _ => {}
        }
        Ok(())
    }
}

// ------------------------------------------------------------------ Trace

/// Jedna obserwacja w przebiegu (po kazdej ramce CSI).
#[derive(Clone, Debug, PartialEq)]
pub struct Sample {
    pub t: f64,
    pub label: Option<String>,
    pub label_time: Option<f64>,
    pub state: Option<State>,
    pub motion_score: Option<f64>,
    pub deviation_score: Option<f64>,
}

/// Zbiera przebieg potoku do oceny i testow: obserwacje po kazdej ramce
/// i najwazniejsze zdarzenia. Podlaczenie: `Trace::new("presence").attach(&mut pipeline)`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Trace {
    pub detector: String,
    /// po kazdej ramce CSI, dla detektora `detector`
    pub samples: Vec<Sample>,
    /// (t, etykieta) - tylko faktyczne zmiany
    pub label_changes: Vec<(f64, String)>,
    /// (t, poprzedni, nowy) - zmiany stanu detektora `detector`
    pub transitions: Vec<(f64, State, State)>,
    /// (t_znacznika, t_znacznika + opoznienie + pomiar)
    pub calibration_intervals: Vec<(f64, f64)>,
    /// slowniki kalibracji (format pliku kalibracji)
    pub calibrations: Vec<CalibrationFile>,
    /// opisy bledow kalibracji
    pub calibration_errors: Vec<String>,
    /// (t, nazwa, dane) - znaczniki wyjsciowe z odtwarzanego nagrania
    pub recorded_marks: Vec<(f64, String, Option<Value>)>,
}

impl Trace {
    pub fn new(detector: &str) -> Trace {
        Trace { detector: detector.to_string(), ..Trace::default() }
    }

    /// Podlacza do potoku jako odbiorca szyny i obserwator ramek.
    pub fn attach(self, pipeline: &mut Pipeline) -> Arc<Mutex<Trace>> {
        let shared = Arc::new(Mutex::new(self));
        let sink = shared.clone();
        pipeline.bus.subscribe(Box::new(move |event: &mut Event| {
            sink.lock().unwrap().handle_event(event);
        }));
        let observer = shared.clone();
        pipeline.add_observer(Box::new(move |obs: &Observation| {
            observer.lock().unwrap().observe(obs);
        }));
        shared
    }

    pub fn handle_event(&mut self, event: &Event) {
        match &event.data {
            EventData::Label { label, changed, .. } => {
                if *changed {
                    self.label_changes.push((event.time, label.clone()));
                }
            }
            EventData::CalibrationStarted { excluded_until, .. } => {
                self.calibration_intervals.push((event.time, *excluded_until));
            }
            EventData::CalibrationFinished { calibration, .. } => self.calibrations.push(calibration.clone()),
            EventData::CalibrationFailed { reason, .. } => self.calibration_errors.push(reason.clone()),
            EventData::RecordedMark { name, data } => {
                self.recorded_marks.push((event.time, name.clone(), data.clone()));
            }
            EventData::StateChange { previous, state, .. } if event.sender == self.detector => {
                self.transitions.push((event.time, *previous, *state));
            }
            _ => {}
        }
    }

    pub fn observe(&mut self, obs: &Observation) {
        let s = obs.detectors.get(&self.detector);
        self.samples.push(Sample {
            t: obs.time(),
            label: obs.label.clone(),
            label_time: obs.label_time,
            state: s.map(|s| s.state),
            motion_score: s.map(|s| s.motion_score),
            deviation_score: s.map(|s| s.deviation_score),
        });
    }

    /// Zmiany stanu zapisane na zywo (znaczniki STAN w nagraniu): (t, poprzedni, nowy).
    pub fn live_transitions(&self) -> Vec<(f64, String, String)> {
        self.recorded_marks
            .iter()
            .filter(|(_, name, _)| name == formats::MARK_STATE)
            .filter_map(|(t, _, data)| {
                let d = data.as_ref()?.as_object()?;
                if d.is_empty() {
                    return None;
                }
                let prev = d.get("poprzedni")?.as_str()?.to_string();
                let new = d.get("stan")?.as_str()?.to_string();
                Some((*t, prev, new))
            })
            .collect()
    }

    /// Zmiany stanu z odtworzenia w tej samej postaci co live_transitions().
    pub fn transitions_text(&self) -> Vec<(f64, String, String)> {
        self.transitions
            .iter()
            .map(|(t, a, b)| (*t, a.as_str().to_string(), b.as_str().to_string()))
            .collect()
    }
}

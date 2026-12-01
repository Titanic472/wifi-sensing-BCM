//! Podstawowe typy danych wspolne dla calego pakietu.
//!
//! Nic tu nie robi I/O ani nie czyta zegara.

use std::collections::BTreeMap;
use std::fmt;
use std::sync::Arc;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

/// Nadawca zdarzen potoku.
pub const PIPELINE: &str = "pipeline";
/// Nadawca zdarzen z odtwarzanego nagrania (znaczniki wyjsciowe z przebiegu na zywo).
pub const RECORDING: &str = "recording";
/// Nazwa detektora obecnosci (nadawca jego zdarzen).
pub const PRESENCE: &str = "presence";

// ------------------------------------------------------------------ stany

/// Stany detektora obecnosci. Wartosci tekstowe sa zapisane w nagraniach
/// (etykiety, znaczniki STAN), wiec nie wolno ich zmieniac.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub enum State {
    #[serde(rename = "PUSTO")]
    Empty,
    #[serde(rename = "OBECNOSC_RUCH")]
    Motion,
    #[serde(rename = "OBECNOSC_BEZ_RUCHU")]
    Static,
    /// Stan pomocniczy (nie etykieta): brak kalibracji.
    #[serde(rename = "BRAK_KALIBRACJI")]
    NoCalibration,
    /// Stan pomocniczy (nie etykieta): trwa kalibracja.
    #[serde(rename = "KALIBRACJA")]
    Calibrating,
}

impl State {
    pub const fn as_str(self) -> &'static str {
        match self {
            State::Empty => "PUSTO",
            State::Motion => "OBECNOSC_RUCH",
            State::Static => "OBECNOSC_BEZ_RUCHU",
            State::NoCalibration => "BRAK_KALIBRACJI",
            State::Calibrating => "KALIBRACJA",
        }
    }

    pub fn parse(text: &str) -> Option<State> {
        Some(match text {
            "PUSTO" => State::Empty,
            "OBECNOSC_RUCH" => State::Motion,
            "OBECNOSC_BEZ_RUCHU" => State::Static,
            "BRAK_KALIBRACJI" => State::NoCalibration,
            "KALIBRACJA" => State::Calibrating,
            _ => return None,
        })
    }

    /// Ruch albo bez ruchu = ktos jest w pomieszczeniu.
    pub const fn is_presence(self) -> bool {
        matches!(self, State::Motion | State::Static)
    }
}

impl fmt::Display for State {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

pub const PRESENCE_STATES: [State; 2] = [State::Motion, State::Static];

/// Etykiety, ktore mozna ustawic (prawdziwy stan pokoju).
pub const LABEL_VALUES: [State; 3] = [State::Empty, State::Motion, State::Static];

/// Klawisze ustawiajace etykiete (prawdziwy stan pokoju): 0 pusto, 1 ruch, 2 bez ruchu.
pub const LABEL_KEYS: [(&str, State); 3] =
    [("0", State::Empty), ("1", State::Motion), ("2", State::Static)];

pub fn label_for_key(key: &str) -> Option<State> {
    LABEL_KEYS.iter().find(|(k, _)| *k == key).map(|(_, s)| *s)
}

/// {"0": "PUSTO", "1": ..., "2": ...} (metadane nagrania, panel).
pub fn label_keys_json() -> Value {
    let mut map = Map::new();
    for (key, state) in LABEL_KEYS {
        map.insert(key.to_string(), Value::String(state.as_str().to_string()));
    }
    Value::Object(map)
}

// ------------------------------------------------------------------ wpisy

/// Typ wpisu w nagraniu i w strumieniu wejsciowym potoku.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum EntryKind {
    /// Surowa linia z odbiornika.
    Raw,
    /// Prawdziwy stan pomieszczenia od tej chwili.
    Label,
    /// Znacznik programu: "NAZWA" albo "NAZWA {json}".
    Mark,
    /// Nieznany typ z pliku (zachowany, ale potok go pomija).
    Other(String),
}

impl EntryKind {
    pub fn as_str(&self) -> &str {
        match self {
            EntryKind::Raw => "RAW",
            EntryKind::Label => "LABEL",
            EntryKind::Mark => "MARK",
            EntryKind::Other(s) => s,
        }
    }

    pub fn parse(text: &str) -> EntryKind {
        match text {
            "RAW" => EntryKind::Raw,
            "LABEL" => EntryKind::Label,
            "MARK" => EntryKind::Mark,
            other => EntryKind::Other(other.to_string()),
        }
    }
}

/// Jeden wpis strumienia wejsciowego (i jedna linia nagrania).
#[derive(Clone, Debug, PartialEq)]
pub struct Entry {
    /// s od 1970, zaokraglone do mikrosekund (formats::round6)
    pub time: f64,
    pub kind: EntryKind,
    pub payload: String,
}

impl Entry {
    pub fn new(time: f64, kind: EntryKind, payload: impl Into<String>) -> Entry {
        Entry { time, kind, payload: payload.into() }
    }
}

// ------------------------------------------------------------------ ramki

/// Jeden pakiet CSI.
///
/// `amplitudes` i `blocks` zmieniaja filtry (maska podnosnych, normalizacja);
/// reszta pol zostaje taka, jak przyszla z odbiornika. Wektory sa w `Arc`,
/// wiec klonowanie ramki jest tanie.
#[derive(Clone, Debug, PartialEq)]
pub struct Frame {
    /// czas odebrania (s od 1970)
    pub time: f64,
    /// identyfikator zrodla, np. "serial:COM3"
    pub source: Arc<str>,
    /// znacznik czasu ESP32 (ms)
    pub esp_ms: i64,
    /// surowe wartosci int8 z linii
    pub values: Arc<Vec<i64>>,
    /// amplituda na podnosna
    pub amplitudes: Arc<Vec<f64>>,
    /// Dlugosci kolejnych blokow w `amplitudes` (osobne pola LTF z bufora CSI,
    /// np. LLTF i HT-LTF); pusty = jeden blok. Ustawia filtr subcarrier_mask.
    pub blocks: Arc<Vec<usize>>,
}

impl Frame {
    pub fn new(time: f64, source: Arc<str>, esp_ms: i64, values: Vec<i64>, amplitudes: Vec<f64>) -> Frame {
        Frame {
            time,
            source,
            esp_ms,
            values: Arc::new(values),
            amplitudes: Arc::new(amplitudes),
            blocks: Arc::new(Vec::new()),
        }
    }

    /// Kopia z nowymi amplitudami (i opcjonalnie nowymi blokami).
    pub fn with_amplitudes(&self, amplitudes: Vec<f64>, blocks: Option<Vec<usize>>) -> Frame {
        Frame {
            time: self.time,
            source: self.source.clone(),
            esp_ms: self.esp_ms,
            values: self.values.clone(),
            amplitudes: Arc::new(amplitudes),
            blocks: match blocks {
                Some(b) => Arc::new(b),
                None => self.blocks.clone(),
            },
        }
    }
}

// ------------------------------------------------------------- kalibracja

/// Plik kalibracji (JSON):
/// `{"format": "wifi-sensing-kalibracja", "version": 3, "created": "...",
///   "context": {...}, "filters": {nazwa: {...}}, "detectors": {nazwa: {...}}}`
///
/// Format jest taki sam jak w wersji Python, wiec stare pliki z kalibracje/
/// (wersja 3) da sie wczytac. Sprawdzanie: formats::normalize_calibration.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CalibrationFile {
    pub format: String,
    pub version: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub created: Option<String>,
    #[serde(default, skip_serializing_if = "Value::is_null")]
    pub context: Value,
    pub filters: Map<String, Value>,
    pub detectors: Map<String, Value>,
    /// Inne klucze z pliku (zachowane przy ponownym zapisie).
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

/// Informacje o zebranych danych kalibracyjnych, wspolne dla elementow.
#[derive(Clone, Debug, PartialEq)]
pub struct CalibrationContext {
    /// od kiedy zbierano ramki (znacznik + opoznienie)
    pub collect_from: f64,
    /// czas ostatniej zebranej ramki
    pub end: f64,
    /// end - collect_from
    pub duration_s: f64,
    /// wszystkie zebrane ramki, dowolnej dlugosci
    pub n_frames: usize,
    /// n_frames / duration_s (pakiety na sekunde)
    pub rate: f64,
    /// ile ramek potrzebuja detektory (sprawdza filtr wybierajacy ramki)
    pub min_frames: usize,
}

// --------------------------------------------------------------- zdarzenia

/// Zdarzenie z potoku, filtra albo detektora.
///
/// `sender` to nazwa elementu ("presence", "pipeline", "recording").
/// Odbiorcy szyny dostaja `&mut Event` i moga uzupelnic dane (np. sciezke
/// zapisanego pliku kalibracji w `CalibrationFinished::file`).
#[derive(Clone, Debug, PartialEq)]
pub struct Event {
    pub time: f64,
    pub sender: String,
    pub data: EventData,
}

/// Dane zdarzenia. Nazwy typow (`Event::kind`) sa takie jak w wersji Python.
#[derive(Clone, Debug, PartialEq)]
pub enum EventData {
    /// "label" (sender pipeline)
    Label { label: String, previous: Option<String>, changed: bool, recorded: bool },
    /// "calibration_started" (sender pipeline)
    CalibrationStarted { delay_s: f64, duration_s: f64, collect_from: f64, excluded_until: f64, ignored: bool },
    /// "calibration_finished" (sender pipeline); `summary` = [(nazwa elementu, opis)]
    /// w kolejnosci: filtry, potem detektory; `file` uzupelnia CalibrationFileSink.
    CalibrationFinished { calibration: CalibrationFile, summary: Vec<(String, String)>, file: Option<String> },
    /// "calibration_failed" (sender pipeline); load = blad wczytania gotowej kalibracji
    CalibrationFailed { reason: String, load: bool },
    /// "calibration_loaded" (sender pipeline)
    CalibrationLoaded { path: Option<String>, calibration: CalibrationFile },
    /// "parse_error" (sender pipeline)
    ParseError { error: String, line: String },
    /// "device_log" (sender pipeline)
    DeviceLog { line: String },
    /// "serial_lag" (sender pipeline): active=true ostrzezenie, false = powrot do normy
    SerialLag { lag_s: f64, active: bool },
    /// "recorded_mark" (sender recording): znaczniki wyjsciowe z odtwarzanego nagrania
    RecordedMark { name: String, data: Option<Value> },
    /// "state_change" (sender = nazwa detektora, np. presence)
    StateChange { previous: State, state: State, motion_score: f64, deviation_score: f64, window: usize },
    /// Zdarzenie innego (przyszlego) detektora: typ + dane JSON.
    Custom { kind: String, data: Value },
}

impl Event {
    pub fn new(time: f64, sender: impl Into<String>, data: EventData) -> Event {
        Event { time, sender: sender.into(), data }
    }

    /// Nazwa typu zdarzenia, jak w wersji Python ("state_change", "label", ...).
    pub fn kind(&self) -> &str {
        match &self.data {
            EventData::Label { .. } => "label",
            EventData::CalibrationStarted { .. } => "calibration_started",
            EventData::CalibrationFinished { .. } => "calibration_finished",
            EventData::CalibrationFailed { .. } => "calibration_failed",
            EventData::CalibrationLoaded { .. } => "calibration_loaded",
            EventData::ParseError { .. } => "parse_error",
            EventData::DeviceLog { .. } => "device_log",
            EventData::SerialLag { .. } => "serial_lag",
            EventData::RecordedMark { .. } => "recorded_mark",
            EventData::StateChange { .. } => "state_change",
            EventData::Custom { kind, .. } => kind,
        }
    }

    /// Przejscie z PUSTO do obecnosci = alarm.
    pub fn is_alarm(&self) -> bool {
        matches!(self.data, EventData::StateChange { previous: State::Empty, state, .. } if state.is_presence())
    }

    /// Dane zdarzenia jako obiekt JSON z kluczami jak w wersji Python
    /// (pliki zdarzen, znaczniki ZDARZENIE w nagraniu).
    pub fn data_json(&self) -> Value {
        use serde_json::json;
        match &self.data {
            EventData::Label { label, previous, changed, recorded } => {
                json!({"label": label, "previous": previous, "changed": changed, "recorded": recorded})
            }
            EventData::CalibrationStarted { delay_s, duration_s, collect_from, excluded_until, ignored } => json!({
                "delay_s": delay_s, "duration_s": duration_s, "collect_from": collect_from,
                "excluded_until": excluded_until, "ignored": ignored,
            }),
            EventData::CalibrationFinished { calibration, summary, file } => {
                let mut s = Map::new();
                for (name, text) in summary {
                    s.insert(name.clone(), Value::String(text.clone()));
                }
                let mut out = json!({"calibration": calibration, "summary": s});
                if let Some(file) = file {
                    out["file"] = Value::String(file.clone());
                }
                out
            }
            EventData::CalibrationFailed { reason, load } => json!({"reason": reason, "load": load}),
            EventData::CalibrationLoaded { path, calibration } => json!({"path": path, "calibration": calibration}),
            EventData::ParseError { error, line } => json!({"error": error, "line": line}),
            EventData::DeviceLog { line } => json!({"line": line}),
            EventData::SerialLag { lag_s, active } => json!({"lag_s": lag_s, "active": active}),
            EventData::RecordedMark { name, data } => json!({"name": name, "data": data}),
            EventData::StateChange { previous, state, motion_score, deviation_score, window } => json!({
                "previous": previous.as_str(), "state": state.as_str(),
                "motion_score": motion_score, "deviation_score": deviation_score, "window": window,
            }),
            EventData::Custom { data, .. } => data.clone(),
        }
    }
}

// ---------------------------------------------------------------- komendy

/// Komenda z panelu (albo z programu) wykonywana przez watek potoku.
/// Komendy trafiaja do nagrania (LABEL albo MARK), wiec odtworzenie widzi je
/// w tej samej kolejnosci.
#[derive(Clone, Debug, PartialEq)]
// LoadCalibration jest duzy, ale wysylany rzadko (kolejka komend), wiec bez Box.
#[allow(clippy::large_enum_variant)]
pub enum Command {
    /// (Ponowna) kalibracja na pustym pokoju.
    StartCalibration,
    /// Prawdziwy stan pomieszczenia od tej chwili.
    SetLabel(String),
    /// Uzyj gotowej kalibracji (juz sprawdzonej przez formats::normalize_calibration).
    LoadCalibration { data: CalibrationFile, path: Option<String> },
}

/// Cos, co przyjmuje komendy z innych watkow (uchwyt potoku; w testach atrapa).
pub trait CommandSink: Send + Sync {
    fn submit(&self, command: Command);
}

/// Reakcja na klawisz panelu: k = kalibracja, 0/1/2 = etykieta. false = nieznany klawisz.
pub fn handle_key(sink: &dyn CommandSink, key: &str) -> bool {
    if key == "k" {
        sink.submit(Command::StartCalibration);
        return true;
    }
    match label_for_key(key) {
        Some(state) => {
            sink.submit(Command::SetLabel(state.as_str().to_string()));
            true
        }
        None => false,
    }
}

// ------------------------------------------------------------ obserwacje

/// Biezacy stan detektora (bez historii).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DetectorSnapshot {
    pub state: State,
    pub motion_score: f64,
    pub deviation_score: f64,
}

/// Migawka po kazdej poprawnie sparsowanej ramce CSI (takze odrzuconej przez
/// filtr i takze w czasie kalibracji). Na tym opiera sie ocena i panel.
#[derive(Clone, Debug)]
pub struct Observation {
    pub frame: Frame,
    /// biezaca etykieta
    pub label: Option<String>,
    /// czas ostatniej zmiany etykiety
    pub label_time: Option<f64>,
    /// trwa kalibracja (oczekiwanie albo zbieranie)
    pub calibrating: bool,
    /// ramka przeszla filtry i trafila do detektorow
    pub accepted: bool,
    /// nazwa detektora -> snapshot()
    pub detectors: BTreeMap<String, DetectorSnapshot>,
}

impl Observation {
    pub fn time(&self) -> f64 {
        self.frame.time
    }
}

/// Stan detektora w migawce potoku.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DetectorStatus {
    pub snapshot: DetectorSnapshot,
    pub calibrated: bool,
}

/// Niezmienna migawka stanu potoku dla panelu (czytana z innego watku).
#[derive(Clone, Debug, PartialEq)]
pub struct Snapshot {
    /// czas ostatniego wpisu
    pub time: Option<f64>,
    pub label: Option<String>,
    pub recording: bool,
    pub calibrated: bool,
    /// (start, zbieranie_od, koniec) trwajacej kalibracji
    pub calibration_run: Option<(f64, f64, f64)>,
    pub detectors: BTreeMap<String, DetectorStatus>,
    pub n_frames: u64,
    pub last_rssi: Option<i64>,
}

/// Faza kalibracji: "czekam" (czas na wyjscie z pokoju) albo "zbieram".
pub const PHASE_WAITING: &str = "czekam";
pub const PHASE_COLLECTING: &str = "zbieram";

/// (faza, pozostale_sekundy) albo None, gdy nie trwa kalibracja.
pub fn calibration_progress(snapshot: Option<&Snapshot>, now: f64) -> Option<(&'static str, f64)> {
    let (_, collect_from, ends_at) = snapshot?.calibration_run?;
    if now < collect_from {
        Some((PHASE_WAITING, collect_from - now))
    } else {
        Some((PHASE_COLLECTING, (ends_at - now).max(0.0)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    #[test]
    fn state_strings_round_trip() {
        for s in [State::Empty, State::Motion, State::Static, State::NoCalibration, State::Calibrating] {
            assert_eq!(State::parse(s.as_str()), Some(s));
            assert_eq!(serde_json::to_value(s).unwrap(), Value::String(s.as_str().into()));
        }
    }

    #[test]
    fn keys_send_commands() {
        struct Fake(Mutex<Vec<Command>>);
        impl CommandSink for Fake {
            fn submit(&self, command: Command) {
                self.0.lock().unwrap().push(command);
            }
        }
        let fake = Fake(Mutex::new(Vec::new()));
        assert!(handle_key(&fake, "k"));
        assert!(handle_key(&fake, "1"));
        assert!(!handle_key(&fake, "x"));
        assert_eq!(
            *fake.0.lock().unwrap(),
            vec![Command::StartCalibration, Command::SetLabel("OBECNOSC_RUCH".into())]
        );
    }

    #[test]
    fn alarm_only_from_empty_to_presence() {
        let ev = |previous, state| Event::new(0.0, PRESENCE, EventData::StateChange {
            previous, state, motion_score: 0.0, deviation_score: 0.0, window: 10 });
        assert!(ev(State::Empty, State::Motion).is_alarm());
        assert!(ev(State::Empty, State::Static).is_alarm());
        assert!(!ev(State::Motion, State::Static).is_alarm());
        assert!(!ev(State::Motion, State::Empty).is_alarm());
    }
}

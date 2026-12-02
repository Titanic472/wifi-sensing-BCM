//! Odtwarzanie nagrania do oceny: konfiguracja z nagrania + opcjonalne
//! nadpisania parametrow i zewnetrzna kalibracja (z pliku albo z calego innego
//! nagrania pustego pokoju).

use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde_json::Value;
use wifi_sensing::app::build_pipeline;
use wifi_sensing::config::{config_from_metadata, set_path, validate, ComponentKind, Config, ConfigError};
use wifi_sensing::detectors::DETECTOR_NAMES;
use wifi_sensing::events::{EventBus, Trace};
use wifi_sensing::filters::FILTER_NAMES;
use wifi_sensing::formats;
use wifi_sensing::model::{CalibrationFile, Entry, EntryKind, Frame, PRESENCE};
use wifi_sensing::pipeline::Pipeline;
use wifi_sensing::sources::RecordingSource;

/// Blad odtworzenia: konfiguracja (polecenie konczy sie kodem 2) albo inny
/// (brak pliku, zly format, kalibracja - nagranie jest pomijane).
#[derive(Clone, Debug, PartialEq)]
pub enum EvalError {
    Config(ConfigError),
    Other(String),
}

impl fmt::Display for EvalError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            EvalError::Config(e) => write!(f, "{e}"),
            EvalError::Other(e) => f.write_str(e),
        }
    }
}

impl std::error::Error for EvalError {}

impl From<ConfigError> for EvalError {
    fn from(e: ConfigError) -> EvalError {
        EvalError::Config(e)
    }
}

/// Wynik odtworzenia nagrania na potrzeby oceny.
#[derive(Clone, Debug)]
pub struct EvalReplay {
    pub path: String,
    pub description: Option<String>,
    pub config: Config,
    /// parametry albo kalibracja inne niz na zywo
    pub overridden: bool,
    pub trace: Trace,
    /// czas pierwszego wpisu
    pub start: f64,
    /// kalibracja po zakonczeniu odtwarzania
    pub calibration: Option<CalibrationFile>,
    /// najwieksze opoznienie odbioru (pipeline::ReceiveLag)
    pub max_lag_s: f64,
}

impl EvalReplay {
    /// Czy zmiany stanu z odtworzenia == zapisane na zywo (None, gdy nadpisane).
    pub fn live_consistent(&self) -> Option<bool> {
        if self.overridden {
            return None;
        }
        Some(self.trace.transitions_text() == self.trace.live_transitions())
    }
}

/// Rozwija wzorce typu nagrania/*.tsv (PowerShell i cmd tego nie robia).
pub fn expand_paths(patterns: &[String]) -> Vec<PathBuf> {
    let mut paths = Vec::new();
    for pattern in patterns {
        if pattern.contains(['*', '?', '[']) {
            let mut found: Vec<String> = match glob::glob(pattern) {
                Ok(it) => it.filter_map(Result::ok).map(|p| p.to_string_lossy().into_owned()).collect(),
                Err(_) => Vec::new(),
            };
            found.sort();
            paths.extend(found.into_iter().map(PathBuf::from));
        } else {
            paths.push(PathBuf::from(pattern));
        }
    }
    paths
}

/// Nadpisuje klucze konfiguracji ("detectors.presence.margin", 2.0). Nieznany
/// klucz to ConfigError (set_path sam nie sprawdza parametrow elementow, a
/// literowka dawalaby po cichu ten sam wynik). Wartosci null sa pomijane.
pub fn apply_overrides(cfg: &mut Config, overrides: &[(String, Value)]) -> Result<(), ConfigError> {
    for (path, value) in overrides {
        if value.is_null() {
            continue;
        }
        let mut value = value.clone();
        let parts: Vec<&str> = path.split('.').collect();
        if parts.len() == 3 && (parts[0] == "filters" || parts[0] == "detectors") {
            let (kind_name, name, key) = (parts[0], parts[1], parts[2]);
            let (kind, registry): (ComponentKind, &[&str]) = if kind_name == "filters" {
                (ComponentKind::Filters, &FILTER_NAMES)
            } else {
                (ComponentKind::Detectors, &DETECTOR_NAMES)
            };
            if !registry.contains(&name) {
                return Err(ConfigError(format!("nieznany element {kind_name}.{name} w kluczu {path}")));
            }
            let mut known = Config::default().component_params(kind, name);
            for (k, v) in cfg.component_params(kind, name) {
                known.insert(k, v);
            }
            let Some(current) = known.get(key) else {
                let mut names: Vec<&String> = known.keys().collect();
                names.sort();
                let names: Vec<&str> = names.iter().map(|s| s.as_str()).collect();
                return Err(ConfigError(format!("nieznany parametr {path} (znane: {})", names.join(", "))));
            };
            // liczba calkowita dla parametru zmiennoprzecinkowego -> float
            if current.is_f64() && (value.is_i64() || value.is_u64()) {
                if let Some(x) = value.as_f64() {
                    value = Value::from(x);
                }
            }
        }
        set_path(cfg, path, value)?;
    }
    validate(cfg)
}

/// Wszystkie poprawne pakiety CSI z wpisow nagrania (uciete linie pomijane).
pub fn frames_from_entries(entries: &[Entry], source_id: &str) -> Vec<Frame> {
    let source: Arc<str> = Arc::from(source_id);
    let mut frames = Vec::new();
    for e in entries {
        if e.kind != EntryKind::Raw {
            continue;
        }
        let line = e.payload.trim();
        if !line.starts_with("CSI,") {
            continue;
        }
        if let Ok((esp_ms, values, amplitudes)) = formats::parse_csi_line(line) {
            frames.push(Frame::new(e.time, source.clone(), esp_ms, values, amplitudes));
        }
    }
    frames
}

/// Kalibracja ze WSZYSTKICH pakietow nagrania pustego pokoju.
pub fn calibration_from_recording(path: &Path, pipeline: &mut Pipeline) -> Result<CalibrationFile, String> {
    let source = RecordingSource::open(path)?;
    let source_id = format!("recording:{}", path.file_name().map(|n| n.to_string_lossy()).unwrap_or_default());
    let frames = frames_from_entries(&source.entries, &source_id);
    if frames.len() < 2 {
        return Err(format!("{}: za malo pakietow CSI do kalibracji", path.display()));
    }
    let (first, last) = (frames[0].time, frames[frames.len() - 1].time);
    pipeline.calibrate_on(&frames, first, last)
}

/// Przepuszcza nagranie przez potok.
///
/// overrides: [("detectors.presence.margin", 2.0), ...] (null = pomijane);
/// calibration: plik kalibracji (JSON) zamiast kalibracji z nagrania;
/// calib_recording: nagranie pustego pokoju, na calosci ktorego kalibrujemy.
pub fn replay_for_evaluation(
    path: &Path,
    overrides: &[(String, Value)],
    calibration: Option<&Path>,
    calib_recording: Option<&Path>,
) -> Result<EvalReplay, EvalError> {
    if calibration.is_some() && calib_recording.is_some() {
        return Err(EvalError::Other("podaj tylko jedno: calibration albo calib_recording".into()));
    }
    let mut source = RecordingSource::open(path).map_err(EvalError::Other)?;
    let base = config_from_metadata(&source.metadata);
    let mut cfg = base.clone();
    apply_overrides(&mut cfg, overrides)?;
    let mut overridden = cfg.to_value() != base.to_value();

    let external = calibration.is_some() || calib_recording.is_some();
    let mut pipeline = build_pipeline(&cfg, EventBus::strict(), false, !external)?;
    let trace = Trace::new(PRESENCE).attach(&mut pipeline);
    if let Some(file) = calibration {
        let data = formats::read_calibration(file).map_err(EvalError::Other)?;
        pipeline.apply_calibration(data).map_err(EvalError::Other)?;
    } else if let Some(rec) = calib_recording {
        calibration_from_recording(rec, &mut pipeline).map_err(EvalError::Other)?;
    }
    overridden = overridden || external;

    let start = source.entries.first().map(|e| e.time).unwrap_or(0.0);
    let description = source.metadata.get("opis").and_then(Value::as_str).map(str::to_string);
    pipeline.run(&mut source);
    let trace = trace.lock().map(|t| t.clone()).unwrap_or_else(|e| e.into_inner().clone());
    Ok(EvalReplay {
        path: path.display().to_string(),
        description,
        config: cfg,
        overridden,
        trace,
        start,
        calibration: pipeline.calibration.clone(),
        max_lag_s: pipeline.lag.max_lag_s,
    })
}

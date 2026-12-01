//! Konfiguracja: struktury, wczytanie TOML i budowa elementow z rejestru.
//!
//! Kolejnosc (kazda kolejna warstwa nadpisuje poprzednia):
//! 1. wartosci domyslne (`Config::default()`),
//! 2. configs/default.toml (te same wartosci, opisane dla ludzi),
//! 3. plik podany przez --config (moze zawierac tylko czesc kluczy),
//! 4. opcje z linii polecen.
//!
//! Przy odtwarzaniu nagrania konfiguracja pochodzi z metadanych nagrania
//! (klucz "config"), a nie z plikow.

use std::collections::BTreeMap;
use std::fmt;
use std::path::Path;

use serde_json::{json, Map, Value};

use crate::detectors::{build_detector, Detector, DETECTOR_NAMES};
use crate::filters::{build_filter, Filter, FILTER_NAMES};
use crate::model::LABEL_VALUES;

/// Sciezka domyslnego pliku konfiguracji (wzgledem katalogu roboczego = korzen repozytorium).
pub const DEFAULT_CONFIG_PATH: &str = "configs/default.toml";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConfigError(pub String);

impl fmt::Display for ConfigError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for ConfigError {}

#[derive(Clone, Debug, PartialEq)]
pub struct SerialConfig {
    pub port: Option<String>,
    pub baudrate: u32,
}

#[derive(Clone, Debug, PartialEq)]
pub struct CalibrationConfig {
    pub delay_s: f64,
    pub duration_s: f64,
    pub load: Option<String>,
}

/// [filters]: chain + tabele parametrow [filters.<nazwa>]
#[derive(Clone, Debug, PartialEq)]
pub struct FiltersConfig {
    pub chain: Vec<String>,
    pub params: BTreeMap<String, Map<String, Value>>,
}

/// [detectors]: enabled + tabele parametrow [detectors.<nazwa>]
#[derive(Clone, Debug, PartialEq)]
pub struct DetectorsConfig {
    pub enabled: Vec<String>,
    pub params: BTreeMap<String, Map<String, Value>>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct OutputConfig {
    pub events_dir: String,
    pub calibration_dir: String,
    pub recordings_dir: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct RecordingConfig {
    pub enabled: bool,
    pub name: String,
    /// etykieta poczatkowa
    pub label: String,
    pub note: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct SimulatorConfig {
    pub seed: i64,
    pub packets_per_s: f64,
    pub extras: bool,
    pub labels: bool,
    pub speed: f64,
    /// [(start_s, stan)]
    pub scenario: Vec<(f64, String)>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Config {
    pub serial: SerialConfig,
    pub calibration: CalibrationConfig,
    pub filters: FiltersConfig,
    pub detectors: DetectorsConfig,
    pub output: OutputConfig,
    pub recording: RecordingConfig,
    pub simulator: SimulatorConfig,
}

/// Domyslny scenariusz symulatora (kalibracja trwa 10 + 30 s).
pub fn default_scenario() -> Vec<(f64, String)> {
    [(0.0, "PUSTO"), (45.0, "OBECNOSC_RUCH"), (60.0, "OBECNOSC_BEZ_RUCHU"), (75.0, "OBECNOSC_RUCH"), (85.0, "PUSTO")]
        .iter()
        .map(|(t, s)| (*t, s.to_string()))
        .collect()
}

fn obj(value: Value) -> Map<String, Value> {
    match value {
        Value::Object(m) => m,
        _ => Map::new(),
    }
}

impl Default for Config {
    /// Te same wartosci co configs/default.toml (pilnuje tego test).
    fn default() -> Config {
        let mut filter_params = BTreeMap::new();
        filter_params.insert("subcarrier_mask".to_string(), obj(json!({"active_fraction": 0.9})));
        let mut detector_params = BTreeMap::new();
        detector_params.insert(
            "presence".to_string(),
            obj(json!({"window_s": 1.0, "margin": 1.5, "percentile": 99.0, "confirmations": 3})),
        );
        Config {
            serial: SerialConfig { port: None, baudrate: 921600 },
            calibration: CalibrationConfig { delay_s: 10.0, duration_s: 30.0, load: None },
            filters: FiltersConfig {
                chain: vec!["subcarrier_mask".into(), "agc_normalization".into()],
                params: filter_params,
            },
            detectors: DetectorsConfig { enabled: vec!["presence".into()], params: detector_params },
            output: OutputConfig {
                events_dir: "zdarzenia".into(),
                calibration_dir: "kalibracje".into(),
                recordings_dir: "nagrania".into(),
            },
            recording: RecordingConfig {
                enabled: false,
                name: "nagranie".into(),
                label: "PUSTO".into(),
                note: None,
            },
            simulator: SimulatorConfig {
                seed: 1,
                packets_per_s: 10.0,
                extras: true,
                labels: true,
                speed: 1.0,
                scenario: default_scenario(),
            },
        }
    }
}

/// Rodzaj elementu w konfiguracji.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ComponentKind {
    Filters,
    Detectors,
}

/// Liczba calkowita (np. 45.0) jako int w JSON, inaczej float.
fn number_json(x: f64) -> Value {
    if x.fract() == 0.0 && x.is_finite() && x.abs() < 9.0e15 {
        json!(x as i64)
    } else {
        json!(x)
    }
}

fn components_value(list_key: &str, list: &[String], params: &BTreeMap<String, Map<String, Value>>) -> Value {
    let mut m = Map::new();
    m.insert(list_key.to_string(), json!(list));
    for (name, p) in params {
        m.insert(name.clone(), Value::Object(p.clone()));
    }
    Value::Object(m)
}

impl Config {
    /// Obiekt JSON w ukladzie pliku TOML (metadane nagrania, wyniki), kolejnosc
    /// sekcji i kluczy jak w Pythonie: serial, calibration, filters, detectors,
    /// output, recording, simulator.
    pub fn to_value(&self) -> Value {
        let scenario: Vec<Value> =
            self.simulator.scenario.iter().map(|(t, s)| json!([number_json(*t), s])).collect();
        let mut out = Map::new();
        out.insert("serial".into(), json!({"port": self.serial.port, "baudrate": self.serial.baudrate}));
        out.insert(
            "calibration".into(),
            json!({"delay_s": self.calibration.delay_s, "duration_s": self.calibration.duration_s,
                   "load": self.calibration.load}),
        );
        out.insert("filters".into(), components_value("chain", &self.filters.chain, &self.filters.params));
        out.insert("detectors".into(), components_value("enabled", &self.detectors.enabled, &self.detectors.params));
        out.insert(
            "output".into(),
            json!({"events_dir": self.output.events_dir, "calibration_dir": self.output.calibration_dir,
                   "recordings_dir": self.output.recordings_dir}),
        );
        out.insert(
            "recording".into(),
            json!({"enabled": self.recording.enabled, "name": self.recording.name,
                   "label": self.recording.label, "note": self.recording.note}),
        );
        out.insert(
            "simulator".into(),
            json!({"seed": self.simulator.seed, "packets_per_s": self.simulator.packets_per_s,
                   "extras": self.simulator.extras, "labels": self.simulator.labels,
                   "speed": self.simulator.speed, "scenario": scenario}),
        );
        Value::Object(out)
    }

    /// Parametry elementu (kopia), np. component_params(Detectors, "presence").
    pub fn component_params(&self, kind: ComponentKind, name: &str) -> Map<String, Value> {
        let params = match kind {
            ComponentKind::Filters => &self.filters.params,
            ComponentKind::Detectors => &self.detectors.params,
        };
        params.get(name).cloned().unwrap_or_default()
    }
}

// ------------------------------------------------------------ scalanie

fn err(msg: impl Into<String>) -> ConfigError {
    ConfigError(msg.into())
}

fn shown(v: &Value) -> String {
    match v {
        Value::Null => "None".into(),
        Value::Bool(true) => "True".into(),
        Value::Bool(false) => "False".into(),
        Value::String(s) => format!("'{s}'"),
        other => other.to_string(),
    }
}

fn as_bool(v: &Value, at: &str) -> Result<bool, ConfigError> {
    v.as_bool().ok_or_else(|| err(format!("{at}: oczekiwano true/false, jest {}", shown(v))))
}

fn as_float(v: &Value, at: &str) -> Result<f64, ConfigError> {
    match v {
        Value::Number(n) => n.as_f64().ok_or_else(|| err(format!("{at}: oczekiwano liczby"))),
        _ => Err(err(format!("{at}: oczekiwano liczby, jest {}", shown(v)))),
    }
}

fn as_int(v: &Value, at: &str) -> Result<i64, ConfigError> {
    match v {
        Value::Number(n) if n.is_i64() || n.is_u64() => {
            n.as_i64().ok_or_else(|| err(format!("{at}: liczba poza zakresem")))
        }
        _ => Err(err(format!("{at}: oczekiwano liczby calkowitej, jest {}", shown(v)))),
    }
}

/// Tekst wymagany (np. folder).
fn as_text(v: &Value, at: &str) -> Result<String, ConfigError> {
    match v {
        Value::String(s) => Ok(s.clone()),
        _ => Err(err(format!("{at}: oczekiwano tekstu, jest {}", shown(v)))),
    }
}

/// Tekst opcjonalny: null albo "" = brak.
fn as_opt_text(v: &Value, at: &str) -> Result<Option<String>, ConfigError> {
    match v {
        Value::Null => Ok(None),
        Value::String(s) if s.is_empty() => Ok(None),
        Value::String(s) => Ok(Some(s.clone())),
        _ => Err(err(format!("{at}: oczekiwano tekstu, jest {}", shown(v)))),
    }
}

fn as_scenario(v: &Value, at: &str) -> Result<Vec<(f64, String)>, ConfigError> {
    let items = v.as_array().ok_or_else(|| err(format!("{at}: oczekiwano listy, jest {}", shown(v))))?;
    items
        .iter()
        .map(|item| {
            let bad = || err(format!("{at}: oczekiwano listy par [start_s, \"STAN\"], jest {}", shown(item)));
            let pair = item.as_array().filter(|p| p.len() == 2).ok_or_else(bad)?;
            let t = pair[0].as_f64().filter(|_| !pair[0].is_boolean()).ok_or_else(bad)?;
            let state = match &pair[1] {
                Value::String(s) => s.clone(),
                Value::Number(n) => n.to_string(),
                _ => return Err(bad()),
            };
            Ok((t, state))
        })
        .collect()
}

const SECTIONS: [&str; 7] = ["serial", "calibration", "filters", "detectors", "output", "recording", "simulator"];

fn section_keys(section: &str) -> &'static [&'static str] {
    match section {
        "serial" => &["port", "baudrate"],
        "calibration" => &["delay_s", "duration_s", "load"],
        "output" => &["events_dir", "calibration_dir", "recordings_dir"],
        "recording" => &["enabled", "name", "label", "note"],
        "simulator" => &["seed", "packets_per_s", "extras", "labels", "speed", "scenario"],
        _ => &[],
    }
}

fn set_field(cfg: &mut Config, section: &str, key: &str, v: &Value) -> Result<(), ConfigError> {
    let at = format!("{section}.{key}");
    let at = at.as_str();
    match (section, key) {
        ("serial", "port") => cfg.serial.port = as_opt_text(v, at)?,
        ("serial", "baudrate") => {
            let b = as_int(v, at)?;
            cfg.serial.baudrate = u32::try_from(b).map_err(|_| err(format!("{at}: zla predkosc {b}")))?;
        }
        ("calibration", "delay_s") => cfg.calibration.delay_s = as_float(v, at)?,
        ("calibration", "duration_s") => cfg.calibration.duration_s = as_float(v, at)?,
        ("calibration", "load") => cfg.calibration.load = as_opt_text(v, at)?,
        ("output", "events_dir") => cfg.output.events_dir = as_text(v, at)?,
        ("output", "calibration_dir") => cfg.output.calibration_dir = as_text(v, at)?,
        ("output", "recordings_dir") => cfg.output.recordings_dir = as_text(v, at)?,
        ("recording", "enabled") => cfg.recording.enabled = as_bool(v, at)?,
        ("recording", "name") => cfg.recording.name = as_text(v, at)?,
        ("recording", "label") => cfg.recording.label = as_text(v, at)?,
        ("recording", "note") => cfg.recording.note = as_opt_text(v, at)?,
        ("simulator", "seed") => cfg.simulator.seed = as_int(v, at)?,
        ("simulator", "packets_per_s") => cfg.simulator.packets_per_s = as_float(v, at)?,
        ("simulator", "extras") => cfg.simulator.extras = as_bool(v, at)?,
        ("simulator", "labels") => cfg.simulator.labels = as_bool(v, at)?,
        ("simulator", "speed") => cfg.simulator.speed = as_float(v, at)?,
        ("simulator", "scenario") => cfg.simulator.scenario = as_scenario(v, at)?,
        _ => return Err(err(format!("nieznany klucz {at}"))),
    }
    Ok(())
}

fn merge_components(cfg: &mut Config, section: &str, value: &Map<String, Value>) -> Result<(), ConfigError> {
    let list_key = if section == "filters" { "chain" } else { "enabled" };
    for (k, v) in value {
        if k == list_key {
            let names: Option<Vec<String>> =
                v.as_array().and_then(|a| a.iter().map(|x| x.as_str().map(str::to_string)).collect());
            let names = names.ok_or_else(|| err(format!("{section}.{list_key}: oczekiwano listy nazw")))?;
            if section == "filters" {
                cfg.filters.chain = names;
            } else {
                cfg.detectors.enabled = names;
            }
        } else if let Value::Object(p) = v {
            let params = if section == "filters" { &mut cfg.filters.params } else { &mut cfg.detectors.params };
            let target = params.entry(k.clone()).or_default();
            for (pk, pv) in p {
                target.insert(pk.clone(), pv.clone());
            }
        } else {
            return Err(err(format!("{section}.{k}: oczekiwano tabeli [{section}.{k}] z parametrami")));
        }
    }
    Ok(())
}

/// Naklada obiekt w ukladzie TOML na konfiguracje (w miejscu); strict=false
/// pomija nieznane sekcje i klucze (metadane starszych nagran).
pub fn merge_value(cfg: &mut Config, data: &Value, strict: bool) -> Result<(), ConfigError> {
    let data = data.as_object().ok_or_else(|| err("konfiguracja musi byc tabela TOML"))?;
    for (key, value) in data {
        if !SECTIONS.contains(&key.as_str()) {
            if strict {
                return Err(err(format!("nieznana sekcja konfiguracji [{key}]")));
            }
            continue;
        }
        let section = value.as_object().ok_or_else(|| err(format!("[{key}] musi byc tabela")))?;
        if key == "filters" || key == "detectors" {
            merge_components(cfg, key, section)?;
            continue;
        }
        let known = section_keys(key);
        for (k, v) in section {
            if !known.contains(&k.as_str()) {
                if strict {
                    return Err(err(format!("nieznany klucz {key}.{k}")));
                }
                continue;
            }
            set_field(cfg, key, k, v)?;
        }
    }
    Ok(())
}

/// Ustawia jedna wartosc, np. set_path(cfg, "detectors.presence.window_s", json!(2.0)).
pub fn set_path(cfg: &mut Config, path: &str, value: Value) -> Result<(), ConfigError> {
    let parts: Vec<&str> = path.split('.').collect();
    if (parts[0] == "filters" || parts[0] == "detectors") && parts.len() == 3 {
        let params = if parts[0] == "filters" { &mut cfg.filters.params } else { &mut cfg.detectors.params };
        params.entry(parts[1].to_string()).or_default().insert(parts[2].to_string(), value);
        return Ok(());
    }
    if parts.len() != 2 || !SECTIONS.contains(&parts[0]) {
        return Err(err(format!("nieznany klucz {path}")));
    }
    let mut inner = Map::new();
    inner.insert(parts[1].to_string(), value);
    let mut outer = Map::new();
    outer.insert(parts[0].to_string(), Value::Object(inner));
    merge_value(cfg, &Value::Object(outer), true)
}

fn toml_to_json(v: toml::Value) -> Value {
    match v {
        toml::Value::String(s) => Value::String(s),
        toml::Value::Integer(i) => json!(i),
        toml::Value::Float(f) => json!(f),
        toml::Value::Boolean(b) => Value::Bool(b),
        toml::Value::Datetime(d) => Value::String(d.to_string()),
        toml::Value::Array(a) => Value::Array(a.into_iter().map(toml_to_json).collect()),
        toml::Value::Table(t) => Value::Object(t.into_iter().map(|(k, v)| (k, toml_to_json(v))).collect()),
    }
}

/// Tekst TOML -> obiekt JSON.
pub fn parse_toml(text: &str) -> Result<Value, String> {
    let table: toml::Table = text.parse().map_err(|e: toml::de::Error| e.to_string())?;
    Ok(toml_to_json(toml::Value::Table(table)))
}

/// Plik TOML -> obiekt JSON.
pub fn read_toml(path: &Path) -> Result<Value, ConfigError> {
    let text = std::fs::read_to_string(path)
        .map_err(|e| err(format!("nie mozna odczytac {}: {e}", path.display())))?;
    parse_toml(&text).map_err(|e| err(format!("{}: blad skladni TOML: {e}", path.display())))
}

fn sorted_names(names: &[&str]) -> String {
    let mut v = names.to_vec();
    v.sort();
    v.join(", ")
}

pub fn validate(cfg: &Config) -> Result<(), ConfigError> {
    for name in &cfg.filters.chain {
        if !FILTER_NAMES.contains(&name.as_str()) {
            return Err(err(format!("nieznany filtr '{name}' (dostepne: {})", sorted_names(&FILTER_NAMES))));
        }
    }
    for name in &cfg.detectors.enabled {
        if !DETECTOR_NAMES.contains(&name.as_str()) {
            return Err(err(format!("nieznany detektor '{name}' (dostepne: {})", sorted_names(&DETECTOR_NAMES))));
        }
    }
    if cfg.calibration.delay_s < 0.0 || cfg.calibration.duration_s <= 0.0 {
        return Err(err("calibration: delay_s >= 0 i duration_s > 0"));
    }
    if !LABEL_VALUES.iter().any(|s| s.as_str() == cfg.recording.label) {
        let names: Vec<&str> = LABEL_VALUES.iter().map(|s| s.as_str()).collect();
        return Err(err(format!("recording.label musi byc jednym z: {}", names.join(", "))));
    }
    if cfg.simulator.packets_per_s <= 0.0 || cfg.simulator.speed < 0.0 {
        return Err(err("simulator: packets_per_s > 0 i speed >= 0"));
    }
    Ok(())
}

/// Domyslny plik konfiguracji: configs/default.toml w katalogu roboczym, a gdy go
/// nie ma - w repozytorium, z ktorego zbudowano program.
pub fn default_config_file() -> Option<std::path::PathBuf> {
    let cwd = Path::new(DEFAULT_CONFIG_PATH);
    if cwd.exists() {
        return Some(cwd.to_path_buf());
    }
    let repo = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..").join(DEFAULT_CONFIG_PATH);
    repo.exists().then_some(repo)
}

/// Args: path - plik TOML uzytkownika; overrides - ("sekcja.klucz", wartosc) z linii
/// polecen (None pomijane); use_default_file - czy wczytac configs/default.toml.
pub fn load_config(
    path: Option<&Path>,
    overrides: &[(&str, Option<Value>)],
    use_default_file: bool,
) -> Result<Config, ConfigError> {
    let mut cfg = Config::default();
    if use_default_file {
        if let Some(default) = default_config_file() {
            merge_value(&mut cfg, &read_toml(&default)?, true)?;
        }
    }
    if let Some(path) = path {
        merge_value(&mut cfg, &read_toml(path)?, true)?;
    }
    for (key, value) in overrides {
        if let Some(value) = value {
            set_path(&mut cfg, key, value.clone())?;
        }
    }
    validate(&cfg)?;
    Ok(cfg)
}

/// Konfiguracja, z ktora nagranie powstalo (klucz "config" metadanych); podstawa
/// to Config::default() (nie pliki), zeby odtworzenie bylo powtarzalne.
pub fn config_from_metadata(metadata: &Map<String, Value>) -> Config {
    let mut cfg = Config::default();
    if let Some(data @ Value::Object(_)) = metadata.get("config") {
        // Bledy typow w starych metadanych: zostaje to, co udalo sie nalozyc
        let mut trial = cfg.clone();
        if merge_value(&mut trial, data, false).is_ok() {
            cfg = trial;
        } else if let Value::Object(sections) = data {
            for (k, v) in sections {
                let mut one = Map::new();
                one.insert(k.clone(), v.clone());
                let mut t = cfg.clone();
                if merge_value(&mut t, &Value::Object(one), false).is_ok() {
                    cfg = t;
                }
            }
        }
    }
    cfg
}

pub fn build_filters(cfg: &Config) -> Result<Vec<Box<dyn Filter>>, ConfigError> {
    cfg.filters
        .chain
        .iter()
        .map(|name| build_filter(name, &cfg.component_params(ComponentKind::Filters, name)).map_err(ConfigError))
        .collect()
}

pub fn build_detectors(cfg: &Config) -> Result<Vec<Box<dyn Detector>>, ConfigError> {
    cfg.detectors
        .enabled
        .iter()
        .map(|name| build_detector(name, &cfg.component_params(ComponentKind::Detectors, name)).map_err(ConfigError))
        .collect()
}

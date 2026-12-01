//! Formaty danych: linie CSI z odbiornika, pliki nagran i pliki kalibracji.
//!
//! Plik nagrania (.tsv, UTF-8), wersja 1 (zgodny z wersja Python):
//!
//! ```text
//! # WIFI-CSI-NAGRANIE v1
//! # {"start": "...", "port": "COM4", "config": {...}}
//! 1733059200.123456<TAB>LABEL<TAB>PUSTO
//! 1733059200.150001<TAB>RAW<TAB>CSI,12345,3,-7,...
//! 1733059200.150120<TAB>RAW<TAB>RSSI,12345,-40
//! 1733059201.000000<TAB>MARK<TAB>KALIBRACJA_START
//! ```

use std::fs::{self, File};
use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use serde_json::{json, Map, Value};

use crate::model::{CalibrationFile, Command, Entry, EntryKind};

pub const RECORDING_HEADER: &str = "# WIFI-CSI-NAGRANIE v1";

pub const MARK_CALIBRATION_START: &str = "KALIBRACJA_START";
pub const MARK_CALIBRATION_LOADED: &str = "KALIBRACJA_WCZYTANA";
pub const MARK_CALIBRATION_END: &str = "KALIBRACJA_KONIEC";
pub const MARK_CALIBRATION_ERROR: &str = "KALIBRACJA_BLAD";
pub const MARK_STATE: &str = "STAN";
pub const MARK_EVENT: &str = "ZDARZENIE";

pub const CALIBRATION_FORMAT: &str = "wifi-sensing-kalibracja";
/// 3: normalizacja osobno dla kazdego pola LTF i odporna cecha ruchu (MAD).
pub const CALIBRATION_VERSION: i64 = 3;

/// Zaokraglenie do mikrosekund dokladnie jak Python `round(x, 6)`
/// (tekst z 6 miejscami po przecinku i z powrotem), zeby czas w pamieci
/// == czas odczytany z nagrania.
pub fn round6(x: f64) -> f64 {
    if !x.is_finite() {
        return x;
    }
    format!("{x:.6}").parse().unwrap_or(x)
}

/// Czas komputera (s od 1970) zaokraglony do mikrosekund.
pub fn now() -> f64 {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs_f64())
        .unwrap_or(0.0);
    round6(secs)
}

fn parse_int(text: &str) -> Result<i64, String> {
    text.trim()
        .parse::<i64>()
        .map_err(|_| format!("invalid literal for int() with base 10: '{text}'"))
}

/// Parsuje linie `CSI,znacznik_czasu_ms,v1,v2,...` -> (esp_ms, wartosci, amplitudy).
/// Wartosci parami (im, re); przy nieparzystej liczbie ostatnia jest pomijana.
/// Err dla linii niepelnej albo uszkodzonej.
pub fn parse_csi_line(line: &str) -> Result<(i64, Vec<i64>, Vec<f64>), String> {
    let parts: Vec<&str> = line.split(',').collect();
    if parts.len() < 3 || parts[0] != "CSI" {
        return Err("to nie jest pelna linia CSI".to_string());
    }
    let esp_ms = parse_int(parts[1])?;
    let values = parts[2..].iter().map(|x| parse_int(x)).collect::<Result<Vec<i64>, String>>()?;
    let amplitudes = values
        .as_chunks::<2>()
        .0
        .iter()
        .map(|&[a, b]| {
            let (a, b) = (a as f64, b as f64);
            (a * a + b * b).sqrt()
        })
        .collect();
    Ok((esp_ms, values, amplitudes))
}

/// `RSSI,znacznik_ms,wartosc` -> wartosc albo None.
pub fn parse_rssi_line(line: &str) -> Option<i64> {
    let parts: Vec<&str> = line.split(',').collect();
    if parts.len() >= 3 {
        parse_int(parts[2]).ok()
    } else {
        None
    }
}

/// Tabulator i nowa linia rozbilyby format - zamieniamy na spacje.
pub fn sanitize(text: &str) -> String {
    text.replace(['\t', '\r', '\n'], " ")
}

// ------------------------------------------------------------ JSON jak w Pythonie

/// Formatowanie JSON z separatorami jak `json.dumps` w Pythonie (", " i ": ").
struct PythonFormatter;

impl serde_json::ser::Formatter for PythonFormatter {
    fn begin_array_value<W: ?Sized + Write>(&mut self, writer: &mut W, first: bool) -> std::io::Result<()> {
        if first {
            Ok(())
        } else {
            writer.write_all(b", ")
        }
    }

    fn begin_object_key<W: ?Sized + Write>(&mut self, writer: &mut W, first: bool) -> std::io::Result<()> {
        if first {
            Ok(())
        } else {
            writer.write_all(b", ")
        }
    }

    fn begin_object_value<W: ?Sized + Write>(&mut self, writer: &mut W) -> std::io::Result<()> {
        writer.write_all(b": ")
    }
}

/// JSON w jednej linii z separatorami jak w Pythonie (metadane nagran, znaczniki).
pub fn to_python_json(value: &impl serde::Serialize) -> String {
    let mut out = Vec::new();
    let mut ser = serde_json::Serializer::with_formatter(&mut out, PythonFormatter);
    if value.serialize(&mut ser).is_err() {
        return "null".to_string();
    }
    String::from_utf8(out).unwrap_or_default()
}

// ---------------------------------------------------------------- znaczniki

/// "NAZWA" albo "NAZWA {json}".
pub fn format_mark(name: &str, data: Option<&Value>) -> String {
    match data {
        None => name.to_string(),
        Some(d) => format!("{name} {}", to_python_json(d)),
    }
}

/// "NAZWA {json}" -> (NAZWA, dane albo None, gdy brak albo zly JSON).
pub fn split_mark(payload: &str) -> (String, Option<Value>) {
    let (name, rest) = match payload.split_once(' ') {
        Some((n, r)) => (n, r),
        None => (payload, ""),
    };
    if rest.is_empty() {
        return (name.to_string(), None);
    }
    (name.to_string(), serde_json::from_str(rest).ok())
}

/// Komenda -> wpis nagrania (tak trafia do pliku i do potoku).
pub fn entry_for_command(command: &Command, t: f64) -> Entry {
    match command {
        Command::SetLabel(label) => Entry::new(t, EntryKind::Label, sanitize(label)),
        Command::StartCalibration => Entry::new(t, EntryKind::Mark, MARK_CALIBRATION_START),
        Command::LoadCalibration { data, path } => {
            let d = json!({"plik": path, "kalibracja": data});
            Entry::new(t, EntryKind::Mark, format_mark(MARK_CALIBRATION_LOADED, Some(&d)))
        }
    }
}

// ---------------------------------------------------------------- nagrania

struct WriterInner {
    file: Option<BufWriter<File>>,
    last_flush: Instant,
    lines_written: u64,
}

/// Zapisuje wpisy do pliku nagrania. Bezpieczny watkowo (metody biora &self).
pub struct RecordingWriter {
    path: PathBuf,
    inner: Mutex<WriterInner>,
}

impl RecordingWriter {
    /// Tworzy plik (i katalogi), zapisuje naglowek i metadane; `label` = etykieta poczatkowa.
    pub fn create(path: &Path, metadata: &Value, label: Option<&str>) -> std::io::Result<RecordingWriter> {
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                fs::create_dir_all(parent)?;
            }
        }
        let mut file = BufWriter::new(File::create(path)?);
        let meta = if metadata.is_object() { metadata.clone() } else { Value::Object(Map::new()) };
        writeln!(file, "{RECORDING_HEADER}")?;
        writeln!(file, "# {}", to_python_json(&meta))?;
        let writer = RecordingWriter {
            path: path.to_path_buf(),
            inner: Mutex::new(WriterInner { file: Some(file), last_flush: Instant::now(), lines_written: 0 }),
        };
        if let Some(label) = label {
            writer.set_label(label, None);
        }
        Ok(writer)
    }

    pub fn path(&self) -> PathBuf {
        self.path.clone()
    }

    pub fn write(&self, entry: &Entry) {
        self.write_line(entry.time, entry.kind.as_str(), &entry.payload);
    }

    fn write_line(&self, t: f64, kind: &str, payload: &str) {
        let payload = sanitize(payload);
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let Some(file) = inner.file.as_mut() else {
            return;
        };
        if writeln!(file, "{t:.6}\t{kind}\t{payload}").is_err() {
            return;
        }
        inner.lines_written += 1;
        // Zapis na dysk co ok. 1 s - przy awarii tracimy najwyzej tyle
        if inner.last_flush.elapsed().as_secs_f64() > 1.0 {
            if let Some(file) = inner.file.as_mut() {
                let _ = file.flush();
            }
            inner.last_flush = Instant::now();
        }
    }

    /// time=None -> now()
    pub fn write_raw(&self, line: &str, time: Option<f64>) {
        self.write_line(time.unwrap_or_else(now), "RAW", line);
    }

    pub fn set_label(&self, label: &str, time: Option<f64>) {
        self.write_line(time.unwrap_or_else(now), "LABEL", label);
    }

    pub fn mark(&self, name: &str, data: Option<&Value>, time: Option<f64>) {
        self.write_line(time.unwrap_or_else(now), "MARK", &format_mark(name, data));
    }

    pub fn lines_written(&self) -> u64 {
        self.inner.lock().unwrap_or_else(|e| e.into_inner()).lines_written
    }

    pub fn closed(&self) -> bool {
        self.inner.lock().unwrap_or_else(|e| e.into_inner()).file.is_none()
    }

    pub fn close(&self) {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(mut file) = inner.file.take() {
            let _ = file.flush();
        }
    }
}

impl Drop for RecordingWriter {
    fn drop(&mut self) {
        self.close();
    }
}

/// Wczytuje plik nagrania -> (metadane, wpisy w kolejnosci z pliku).
pub fn read_recording(path: &Path) -> Result<(Map<String, Value>, Vec<Entry>), String> {
    let bytes = fs::read(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let text = String::from_utf8(bytes).map_err(|e| format!("{}: {e}", path.display()))?;
    let mut lines = text.split('\n').map(|l| l.strip_suffix('\r').unwrap_or(l));
    let first = lines.next().unwrap_or("");
    if first != RECORDING_HEADER {
        let short: String = first.chars().take(40).collect();
        return Err(format!("{}: to nie jest plik nagrania ({short:?})", path.display()));
    }
    let mut metadata = Map::new();
    let mut entries = Vec::new();
    for line in lines {
        if line.is_empty() {
            continue;
        }
        if let Some(rest) = line.strip_prefix("# ") {
            if let Ok(Value::Object(m)) = serde_json::from_str::<Value>(rest) {
                metadata.extend(m);
            }
            continue;
        }
        let mut parts = line.splitn(3, '\t');
        let (Some(t), Some(kind), Some(payload)) = (parts.next(), parts.next(), parts.next()) else {
            continue; // uszkodzona linia (np. przerwany zapis)
        };
        let Ok(t) = t.trim().parse::<f64>() else {
            continue;
        };
        entries.push(Entry::new(t, EntryKind::parse(kind), payload));
    }
    Ok((metadata, entries))
}

// --------------------------------------------------------------- kalibracje

/// Sprawdza slownik kalibracji (format, sekcje, wersja) i zwraca go jako typ.
pub fn normalize_calibration(data: &Value) -> Result<CalibrationFile, String> {
    let unknown = || "nieznany format kalibracji".to_string();
    let obj = data.as_object().ok_or_else(unknown)?;
    if obj.get("format").and_then(Value::as_str) != Some(CALIBRATION_FORMAT) {
        return Err(unknown());
    }
    let filters = obj.get("filters").and_then(Value::as_object).ok_or_else(unknown)?;
    let detectors = obj.get("detectors").and_then(Value::as_object).ok_or_else(unknown)?;
    let version = obj.get("version");
    let version_ok = version.and_then(Value::as_f64).is_some_and(|v| v == CALIBRATION_VERSION as f64)
        && !version.is_some_and(Value::is_boolean);
    if !version_ok {
        let shown = match version {
            None | Some(Value::Null) => "None".to_string(),
            Some(v) => v.to_string(),
        };
        return Err(format!(
            "kalibracja w wersji {shown}, a program wymaga wersji {CALIBRATION_VERSION} (zmienila sie \
             normalizacja i cechy detektora) - skalibruj od nowa na pustym pokoju"
        ));
    }
    let mut extra = Map::new();
    let mut created = None;
    for (k, v) in obj {
        match k.as_str() {
            "format" | "version" | "context" | "filters" | "detectors" => {}
            "created" => match v.as_str() {
                Some(s) => created = Some(s.to_string()),
                None => {
                    extra.insert(k.clone(), v.clone());
                }
            },
            _ => {
                extra.insert(k.clone(), v.clone());
            }
        }
    }
    Ok(CalibrationFile {
        format: CALIBRATION_FORMAT.to_string(),
        version: CALIBRATION_VERSION,
        created,
        context: obj.get("context").cloned().unwrap_or(Value::Null),
        filters: filters.clone(),
        detectors: detectors.clone(),
        extra,
    })
}

pub fn read_calibration(path: &Path) -> Result<CalibrationFile, String> {
    let text = fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let value: Value = serde_json::from_str(&text).map_err(|e| format!("{}: zly JSON: {e}", path.display()))?;
    normalize_calibration(&value)
}

/// Zapis JSON z wcieciem (tworzy katalogi).
pub fn write_calibration(path: &Path, data: &CalibrationFile) -> std::io::Result<PathBuf> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent)?;
        }
    }
    let text = serde_json::to_string_pretty(data).map_err(std::io::Error::other)?;
    fs::write(path, text)?;
    Ok(path.to_path_buf())
}

// ------------------------------------------------------------------- czas

/// Czas lokalny dla znacznika (s od 1970), mikrosekundy zaokraglone jak w
/// Pythonie `datetime.fromtimestamp` (do parzystej).
pub fn local_datetime(t: f64) -> chrono::DateTime<chrono::Local> {
    use chrono::TimeZone;
    let mut secs = t.floor();
    let mut micros = ((t - secs) * 1e6).round_ties_even();
    if micros >= 1e6 {
        secs += 1.0;
        micros -= 1e6;
    }
    chrono::Local
        .timestamp_opt(secs as i64, (micros as u32) * 1000)
        .earliest()
        .unwrap_or_else(chrono::Local::now)
}

/// Jak Python `datetime.isoformat()`: bez czesci ulamkowej, gdy mikrosekundy = 0.
pub fn isoformat(dt: &chrono::DateTime<chrono::Local>) -> String {
    use chrono::Timelike;
    if dt.nanosecond() / 1000 == 0 {
        dt.format("%Y-%m-%dT%H:%M:%S").to_string()
    } else {
        dt.format("%Y-%m-%dT%H:%M:%S%.6f").to_string()
    }
}

/// Czas lokalny znacznika w formacie ISO (jak Python `datetime.fromtimestamp(t).isoformat()`).
pub fn iso_from_timestamp(t: f64) -> String {
    isoformat(&local_datetime(t))
}

/// Biezacy czas lokalny w formacie ISO.
pub fn iso_now() -> String {
    isoformat(&chrono::Local::now())
}
